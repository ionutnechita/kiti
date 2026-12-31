// SPDX-License-Identifier: Apache-2.0
//! From a kit's selection to an ordered list of services.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use kiti_api::v1alpha1::{CatalogService, ServiceCertificate, ServiceSelection};
use serde_json::{Map, Value};

use crate::{Catalog, ServiceError};

/// Default readiness timeout when neither kit nor catalog sets one.
const DEFAULT_TIMEOUT: Duration = Duration::from_mins(5);

/// A selected service, ready to build and deploy.
#[derive(Clone, Debug)]
pub struct ResolvedService {
    pub entry: CatalogService,
    /// Directory relative `path` sources resolve against.
    pub base_dir: Option<PathBuf>,
    pub namespace: String,
    /// Catalog defaults with the kit's values merged over them.
    pub values: Value,
    pub timeout: Duration,
    /// Certificates issued before the service is deployed.
    pub tls: Vec<ServiceCertificate>,
}

impl ResolvedService {
    pub fn name(&self) -> &str {
        &self.entry.name
    }

    /// `dependsOn`, plus cert-manager for services with certificates.
    fn dependencies(&self) -> impl Iterator<Item = &str> {
        let cm = kiti_extensions::CERT_MANAGER;
        let tls = (!self.tls.is_empty() && self.name() != cm).then_some(cm);
        self.entry.depends_on.iter().map(String::as_str).chain(tls)
    }
}

/// Resolve the enabled selections against `catalogs`, dependencies first
/// (otherwise in selection order), for no particular cluster provider.
pub fn resolve(
    selected: &[ServiceSelection],
    catalogs: &[Catalog],
) -> Result<Vec<ResolvedService>, ServiceError> {
    resolve_for(selected, catalogs, None)
}

/// [`resolve`] for the cluster `provider` (`kind`, `rke2`, …): entries
/// limited to other providers are errors, and the entries'
/// `providerValues` for it are merged over their `values`.
pub fn resolve_for(
    selected: &[ServiceSelection],
    catalogs: &[Catalog],
    provider: Option<&str>,
) -> Result<Vec<ResolvedService>, ServiceError> {
    resolve_in(selected, catalogs, provider, &Map::new())
}

/// [`resolve_for`] with the template context of values files whose name
/// ends in `.j2` (rendered with kiti's template engine): the kit, the
/// Day-0 host and registry
/// ([`crate::executor_context`]), plus `service` and `namespace`.
pub fn resolve_in(
    selected: &[ServiceSelection],
    catalogs: &[Catalog],
    provider: Option<&str>,
    context: &Map<String, Value>,
) -> Result<Vec<ResolvedService>, ServiceError> {
    // name -> versions (later catalogs override same name+version).
    let mut index: BTreeMap<&str, Vec<(&CatalogService, Option<&PathBuf>)>> = BTreeMap::new();
    for c in catalogs {
        for s in &c.catalog.spec.services {
            let versions = index.entry(&s.name).or_default();
            if let Some(slot) = versions.iter_mut().find(|(e, _)| e.version == s.version) {
                *slot = (s, c.base_dir.as_ref());
            } else {
                versions.push((s, c.base_dir.as_ref()));
            }
        }
    }
    let mut out = Vec::new();
    for sel in selected.iter().filter(|s| s.enabled) {
        let versions = index
            .get(sel.name.as_str())
            .ok_or_else(|| ServiceError::Unknown(sel.name.clone()))?;
        let (entry, base) = match &sel.version {
            None => versions[0],
            Some(v) => *versions
                .iter()
                .find(|(e, _)| &e.version == v)
                .ok_or_else(|| ServiceError::UnknownVersion {
                    name: sel.name.clone(),
                    version: v.clone(),
                    available: versions
                        .iter()
                        .map(|(e, _)| e.version.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                })?,
        };
        if let Some(p) = provider
            && !entry.providers.is_empty()
            && !entry.providers.iter().any(|x| x == p)
        {
            return Err(ServiceError::Provider {
                service: sel.name.clone(),
                provider: p.to_owned(),
                supported: entry.providers.join(", "),
            });
        }
        let mut values = entry
            .values
            .clone()
            .unwrap_or_else(|| Value::Object(serde_json::Map::default()));
        if let Some(v) = provider.and_then(|p| entry.provider_values.get(p)) {
            merge_values(&mut values, v);
        }
        let namespace = sel
            .namespace
            .clone()
            .unwrap_or_else(|| entry.namespace.clone());
        let mut ctx = context.clone();
        ctx.insert("service".into(), Value::from(sel.name.as_str()));
        ctx.insert("namespace".into(), Value::from(namespace.as_str()));
        for f in &sel.values_files {
            merge_values(&mut values, &read_values_file(f, &ctx)?);
        }
        if let Some(v) = &sel.values {
            merge_values(&mut values, v);
        }
        out.push(ResolvedService {
            entry: entry.clone(),
            base_dir: base.cloned(),
            namespace,
            values,
            timeout: sel.timeout.or(entry.timeout).unwrap_or(DEFAULT_TIMEOUT),
            tls: sel.tls.clone(),
        });
    }
    order(out)
}

/// The text of a kiti-side file: as is, or rendered with `context` when
/// its name ends in `.j2` (values files, local manifests). The context
/// holds no secret values (secrets stay `SecretRef`s in `kit`).
pub(crate) fn template_file(
    path: &Path,
    context: &Map<String, Value>,
) -> Result<String, ServiceError> {
    let text = std::fs::read_to_string(path).map_err(|source| ServiceError::Io {
        path: path.to_owned(),
        source,
    })?;
    if path.extension().is_some_and(|e| e == "j2") {
        return Ok(kiti_template::Engine::new().render(
            &path.display().to_string(),
            &text,
            context,
        )?);
    }
    Ok(text)
}

/// A YAML values file (`valuesFiles` entries are made absolute by the
/// caller, against the kit's directory), templated when it ends in `.j2`.
fn read_values_file(path: &Path, context: &Map<String, Value>) -> Result<Value, ServiceError> {
    let text = template_file(path, context)?;
    let v: Value = serde_norway::from_str(&text).map_err(|e| ServiceError::ValuesFile {
        path: path.to_owned(),
        message: e.to_string(),
    })?;
    match v {
        Value::Object(_) => Ok(v),
        Value::Null => Ok(Value::Object(serde_json::Map::default())),
        _ => Err(ServiceError::ValuesFile {
            path: path.to_owned(),
            message: "expected a map of values".into(),
        }),
    }
}

/// Helm value semantics: maps merge deeply, anything else is replaced.
/// A `null` is kept, so that rendering removes the key from the chart's
/// defaults too.
pub(crate) fn merge_values(base: &mut Value, overlay: &Value) {
    match (base, overlay) {
        (Value::Object(b), Value::Object(o)) => {
            for (k, v) in o {
                if let Some(slot) = b.get_mut(k) {
                    merge_values(slot, v);
                } else {
                    b.insert(k.clone(), v.clone());
                }
            }
        }
        (b, o) => *b = o.clone(),
    }
}

/// `v` without the map keys set to `null`, for consumers that are not a
/// chart.
pub(crate) fn without_nulls(v: Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.into_iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k, without_nulls(v)))
                .collect(),
        ),
        other => other,
    }
}

/// Stable topological order by `dependsOn`.
fn order(services: Vec<ResolvedService>) -> Result<Vec<ResolvedService>, ServiceError> {
    let pos: HashMap<String, usize> = services
        .iter()
        .enumerate()
        .map(|(i, s)| (s.name().to_owned(), i))
        .collect();
    for s in &services {
        for d in s.dependencies() {
            if !pos.contains_key(d) {
                return Err(ServiceError::MissingDependency {
                    service: s.name().to_owned(),
                    dependency: d.to_owned(),
                });
            }
        }
    }
    let mut done = vec![false; services.len()];
    let mut order = Vec::with_capacity(services.len());
    while order.len() < services.len() {
        let next = (0..services.len())
            .find(|&i| !done[i] && services[i].dependencies().all(|d| done[pos[d]]));
        let Some(i) = next else {
            let stuck: Vec<&str> = (0..services.len())
                .filter(|&i| !done[i])
                .map(|i| services[i].name())
                .collect();
            return Err(ServiceError::Cycle(stuck.join(", ")));
        };
        done[i] = true;
        order.push(i);
    }
    let mut slots: Vec<Option<ResolvedService>> = services.into_iter().map(Some).collect();
    Ok(order
        .into_iter()
        .map(|i| slots[i].take().expect("each once"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::parse_for_test;
    use serde_json::json;

    const CAT: &str = r"
apiVersion: kiti.dev/v1alpha1
kind: ServiceCatalog
metadata: {name: t}
spec:
  services:
    - {name: app, version: '2', namespace: apps, chart: {path: app2}, dependsOn: [db], values: {a: 1, nested: {x: 1, y: 2}}}
    - {name: app, version: '1', namespace: apps, chart: {path: app1}}
    - {name: db, version: '9', namespace: data, manifests: {path: db.yaml}, timeout: 2m}
    - {name: loop1, version: '1', namespace: n, chart: {path: l}, dependsOn: [loop2]}
    - {name: loop2, version: '1', namespace: n, chart: {path: l}, dependsOn: [loop1]}
";

    fn sel(v: Value) -> Vec<ServiceSelection> {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn resolves_versions_values_and_order() {
        let cats = [parse_for_test(CAT).unwrap()];
        let r = resolve(
            &sel(json!([
                {"name": "app", "values": {"nested": {"y": 3, "x": null}}},
                {"name": "db", "namespace": "custom"},
                {"name": "gone", "enabled": false},
            ])),
            &cats,
        )
        .unwrap();
        let names: Vec<_> = r.iter().map(ResolvedService::name).collect();
        assert_eq!(names, ["db", "app"]);
        assert_eq!(r[0].namespace, "custom");
        assert_eq!(r[0].timeout, Duration::from_mins(2));
        assert_eq!(r[1].entry.version, "2");
        assert_eq!(r[1].values, json!({"a": 1, "nested": {"x": null, "y": 3}}));
        assert_eq!(
            without_nulls(r[1].values.clone()),
            json!({"a": 1, "nested": {"y": 3}})
        );

        let r = resolve(&sel(json!([{"name": "app", "version": "1"}])), &cats).unwrap();
        assert_eq!(r[0].entry.version, "1");
    }

    #[test]
    fn null_values_remove_chart_defaults() {
        let d = tempfile::tempdir().unwrap();
        let write = |f: &str, text: &str| {
            let p = d.path().join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        write("Chart.yaml", "apiVersion: v2\nname: c\nversion: 1.0.0\n");
        write(
            "values.yaml",
            "a: {b: 1, c: 2}\ntop: {x: 1}\nagain: {old: 1, set: 1}\next: {z: 1}\n",
        );
        write(
            "values.schema.json",
            r#"{"properties": {"a": {"properties": {"b": {"type": "integer"}}},
                "top": {"type": "object"}}}"#,
        );
        write(
            "templates/cm.yaml",
            "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: c}\n\
             data:\n  all: '{{ omit .Values \"sub\" \"global\" | toJson }}'\n  \
             sub: '{{ omit .Values.sub \"global\" | toJson }}'\n",
        );
        write(
            "charts/sub/Chart.yaml",
            "apiVersion: v2\nname: sub\nversion: 1.0.0\n",
        );
        write("charts/sub/values.yaml", "s: 1\nt: 2\n");

        let cats = [parse_for_test(CAT).unwrap()];
        let files = tempfile::tempdir().unwrap();
        let f = files.path().join("v.yaml");
        std::fs::write(&f, "top: null\nagain: null\nsub: {s: null}\n").unwrap();
        let mut s = sel(json!([{"name": "db", "values": {
            "a": {"b": null}, "again": {"set": 2},
        }}]));
        s[0].values_files = vec![f];
        let svc = resolve(&s, &cats).unwrap().remove(0);
        let mut chart_svc = svc.clone();
        chart_svc.entry.manifests = None;
        let r = crate::render::render_service(
            &chart_svc,
            d.path(),
            svc.values,
            crate::render::RenderOptions::default(),
        )
        .unwrap();
        let data = |k: &str| -> Value {
            serde_json::from_str(r.objects[0].data["data"][k].as_str().unwrap()).unwrap()
        };
        // Helm: `again` is set anew by the later layer, so the chart's
        // defaults under it apply again.
        assert_eq!(
            data("all"),
            json!({"a": {"c": 2}, "again": {"old": 1, "set": 2}, "ext": {"z": 1}})
        );
        assert_eq!(data("sub"), json!({"t": 2}));
    }

    #[test]
    fn values_files_merge_between_catalog_and_inline_values() {
        let cats = [parse_for_test(CAT).unwrap()];
        let d = tempfile::tempdir().unwrap();
        let f1 = d.path().join("one.yaml");
        let f2 = d.path().join("two.yaml");
        std::fs::write(&f1, "a: 10\nnested: {x: 5, z: 1}\n").unwrap();
        std::fs::write(&f2, "nested: {z: 2}\nb: {kitiSecret: {env: PW}}\n").unwrap();
        let mut s = sel(json!([{"name": "db"}, {"name": "app", "values": {"nested": {"x": 7}}}]));
        s[1].values_files = vec![f1, f2];
        let r = resolve(&s, &cats).unwrap();
        assert_eq!(
            r[1].values,
            json!({"a": 10, "nested": {"x": 7, "y": 2, "z": 2}, "b": {"kitiSecret": {"env": "PW"}}})
        );
        s[1].values_files = vec![d.path().join("missing.yaml")];
        assert!(matches!(resolve(&s, &cats), Err(ServiceError::Io { .. })));
        std::fs::write(d.path().join("list.yaml"), "[1, 2]\n").unwrap();
        s[1].values_files = vec![d.path().join("list.yaml")];
        assert!(matches!(
            resolve(&s, &cats),
            Err(ServiceError::ValuesFile { .. })
        ));
    }

    #[test]
    fn j2_values_files_see_the_kit_context() {
        let cats = [parse_for_test(CAT).unwrap()];
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("v.yaml.j2");
        std::fs::write(
            &f,
            "registry: \"{{ registry.host }}:{{ registry.port }}\"\nns: {{ namespace }}\n\
             nodes: [{% for n in kit.spec.nodes %}{{ n.address | tojson }}{% if not loop.last %}, {% endif %}{% endfor %}]\n\
             raw: '{{ \"{{\" }} .Values.x }}'\n",
        )
        .unwrap();
        // Without `.j2` the same text is plain YAML (Go templates stay).
        let plain = d.path().join("plain.yaml");
        std::fs::write(&plain, "alert: '{{ $labels.instance }}'\n").unwrap();
        let mut s = sel(json!([{"name": "db", "namespace": "store"}]));
        s[0].values_files = vec![f.clone(), plain];
        let ctx = Map::from_iter([
            (
                "registry".to_owned(),
                json!({"host": "10.0.0.1", "port": 9000}),
            ),
            (
                "kit".to_owned(),
                json!({"spec": {"nodes": [{"address": "10.0.0.11"}, {"address": "10.0.0.12"}]}}),
            ),
        ]);
        let r = resolve_in(&s, &cats, None, &ctx).unwrap();
        assert_eq!(
            r[0].values,
            json!({"registry": "10.0.0.1:9000", "ns": "store", "nodes": ["10.0.0.11", "10.0.0.12"],
                   "raw": "{{ .Values.x }}", "alert": "{{ $labels.instance }}"})
        );
        // Strict: an unknown name is an error, not an empty string.
        std::fs::write(&f, "a: {{ nope.x }}\n").unwrap();
        s[0].values_files = vec![f];
        assert!(matches!(
            resolve_in(&s, &cats, None, &ctx),
            Err(ServiceError::Template(_))
        ));
    }

    #[test]
    fn reports_problems() {
        let cats = [parse_for_test(CAT).unwrap()];
        let err = |v| resolve(&sel(v), &cats).unwrap_err();
        assert!(matches!(
            err(json!([{"name": "nope"}])),
            ServiceError::Unknown(_)
        ));
        assert!(matches!(
            err(json!([{"name": "app", "version": "7"}])),
            ServiceError::UnknownVersion { .. }
        ));
        assert!(matches!(
            err(json!([{"name": "app"}])),
            ServiceError::MissingDependency { .. }
        ));
        assert!(matches!(
            err(json!([{"name": "loop1"}, {"name": "loop2"}])),
            ServiceError::Cycle(_)
        ));
    }

    #[test]
    fn provider_values_limits_and_tls_order() {
        const PCAT: &str = r"
apiVersion: kiti.dev/v1alpha1
kind: ServiceCatalog
metadata: {name: t}
spec:
  services:
    - name: web
      version: '1'
      namespace: web
      chart: {path: w}
      values: {a: 1, b: {x: 1}}
      providerValues: {kind: {b: {y: 2}}}
    - {name: disk, version: '1', namespace: d, chart: {path: d}, providers: [rke2]}
    - {name: cert-manager, version: '1', namespace: cm, chart: {path: c}}
";
        let cats = [parse_for_test(PCAT).unwrap()];
        let web = |p| {
            resolve_for(
                &sel(json!([{"name": "web", "values": {"b": {"x": 3}}}])),
                &cats,
                p,
            )
        };
        assert_eq!(
            web(Some("kind")).unwrap()[0].values,
            json!({"a": 1, "b": {"x": 3, "y": 2}})
        );
        assert_eq!(
            web(Some("rke2")).unwrap()[0].values,
            json!({"a": 1, "b": {"x": 3}})
        );
        assert_eq!(web(None).unwrap()[0].values, json!({"a": 1, "b": {"x": 3}}));

        let disk = |p| resolve_for(&sel(json!([{"name": "disk"}])), &cats, p);
        assert!(disk(Some("rke2")).is_ok() && disk(None).is_ok());
        assert!(matches!(
            disk(Some("kind")),
            Err(ServiceError::Provider { .. })
        ));

        // A service with certificates goes after cert-manager.
        let tls = json!([
            {"name": "web", "tls": [{"secretName": "t", "dnsNames": ["w"]}]},
            {"name": "cert-manager"},
        ]);
        let r = resolve(&sel(tls), &cats).unwrap();
        assert_eq!(
            r.iter().map(ResolvedService::name).collect::<Vec<_>>(),
            ["cert-manager", "web"]
        );
        assert!(matches!(
            resolve(
                &sel(json!([{"name": "web", "tls": [{"secretName": "t", "dnsNames": ["w"]}]}])),
                &cats
            ),
            Err(ServiceError::MissingDependency { .. })
        ));
    }
}

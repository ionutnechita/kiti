// SPDX-License-Identifier: Apache-2.0
//! From a kit's selection to an ordered list of services.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use kiti_api::v1alpha1::{CatalogService, ServiceSelection};
use serde_json::Value;

use crate::{Catalog, ServiceError};

/// Default readiness timeout when neither kit nor catalog sets one.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(300);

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
}

impl ResolvedService {
    pub fn name(&self) -> &str {
        &self.entry.name
    }
}

/// Resolve the enabled selections against `catalogs`, dependencies first
/// (otherwise in selection order).
pub fn resolve(
    selected: &[ServiceSelection],
    catalogs: &[Catalog],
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
        let mut values = entry
            .values
            .clone()
            .unwrap_or_else(|| Value::Object(serde_json::Map::default()));
        if let Some(v) = &sel.values {
            merge_values(&mut values, v);
        }
        out.push(ResolvedService {
            entry: entry.clone(),
            base_dir: base.cloned(),
            namespace: sel
                .namespace
                .clone()
                .unwrap_or_else(|| entry.namespace.clone()),
            values,
            timeout: sel.timeout.or(entry.timeout).unwrap_or(DEFAULT_TIMEOUT),
        });
    }
    order(out)
}

/// Helm value semantics: maps merge deeply, anything else is replaced,
/// `null` removes the key.
fn merge_values(base: &mut Value, overlay: &Value) {
    match (base, overlay) {
        (Value::Object(b), Value::Object(o)) => {
            for (k, v) in o {
                if v.is_null() {
                    b.remove(k);
                } else if let Some(slot) = b.get_mut(k) {
                    merge_values(slot, v);
                } else {
                    b.insert(k.clone(), v.clone());
                }
            }
        }
        (b, o) => *b = o.clone(),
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
        for d in &s.entry.depends_on {
            if !pos.contains_key(d) {
                return Err(ServiceError::MissingDependency {
                    service: s.name().to_owned(),
                    dependency: d.clone(),
                });
            }
        }
    }
    let mut done = vec![false; services.len()];
    let mut order = Vec::with_capacity(services.len());
    while order.len() < services.len() {
        let next = (0..services.len())
            .find(|&i| !done[i] && services[i].entry.depends_on.iter().all(|d| done[pos[d]]));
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
        assert_eq!(r[0].timeout, Duration::from_secs(120));
        assert_eq!(r[1].entry.version, "2");
        assert_eq!(r[1].values, json!({"a": 1, "nested": {"y": 3}}));

        let r = resolve(&sel(json!([{"name": "app", "version": "1"}])), &cats).unwrap();
        assert_eq!(r[0].entry.version, "1");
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
}

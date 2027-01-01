// SPDX-License-Identifier: Apache-2.0
//! The rendering engine: Helm's `engine.Render` plus `renderResources`
//! (notes, manifest splitting, hook detection and install ordering).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use kiti_gotmpl::{Ctx, FuncError, Map, MissingKey, Templates, Value, json};

use crate::chart::{Chart, Metadata};
use crate::error::{Error, Result};
use crate::objects::{Files, KubeVersion, VersionSet};
use crate::values::{self, Node};
use crate::{toml, yaml};

/// Kubernetes version assumed when none is given (Helm 3.19's default).
pub const DEFAULT_KUBE_VERSION: &str = "v1.34.0";

/// API versions Helm assumes when rendering without a cluster.
pub const DEFAULT_API_VERSIONS: &[&str] = &[
    "v1",
    "admissionregistration.k8s.io/v1",
    "admissionregistration.k8s.io/v1alpha1",
    "admissionregistration.k8s.io/v1beta1",
    "internal.apiserver.k8s.io/v1alpha1",
    "apps/v1",
    "apps/v1beta1",
    "apps/v1beta2",
    "authentication.k8s.io/v1",
    "authentication.k8s.io/v1alpha1",
    "authentication.k8s.io/v1beta1",
    "authorization.k8s.io/v1",
    "authorization.k8s.io/v1beta1",
    "autoscaling/v1",
    "autoscaling/v2",
    "autoscaling/v2beta1",
    "autoscaling/v2beta2",
    "batch/v1",
    "batch/v1beta1",
    "certificates.k8s.io/v1",
    "certificates.k8s.io/v1beta1",
    "certificates.k8s.io/v1alpha1",
    "coordination.k8s.io/v1alpha2",
    "coordination.k8s.io/v1beta1",
    "coordination.k8s.io/v1",
    "discovery.k8s.io/v1",
    "discovery.k8s.io/v1beta1",
    "events.k8s.io/v1",
    "events.k8s.io/v1beta1",
    "extensions/v1beta1",
    "flowcontrol.apiserver.k8s.io/v1",
    "flowcontrol.apiserver.k8s.io/v1beta1",
    "flowcontrol.apiserver.k8s.io/v1beta2",
    "flowcontrol.apiserver.k8s.io/v1beta3",
    "networking.k8s.io/v1",
    "networking.k8s.io/v1beta1",
    "node.k8s.io/v1",
    "node.k8s.io/v1alpha1",
    "node.k8s.io/v1beta1",
    "policy/v1",
    "policy/v1beta1",
    "rbac.authorization.k8s.io/v1",
    "rbac.authorization.k8s.io/v1beta1",
    "rbac.authorization.k8s.io/v1alpha1",
    "resource.k8s.io/v1",
    "resource.k8s.io/v1beta2",
    "resource.k8s.io/v1beta1",
    "resource.k8s.io/v1alpha3",
    "scheduling.k8s.io/v1alpha1",
    "scheduling.k8s.io/v1beta1",
    "scheduling.k8s.io/v1",
    "storage.k8s.io/v1beta1",
    "storage.k8s.io/v1",
    "storage.k8s.io/v1alpha1",
    "storagemigration.k8s.io/v1alpha1",
    "apiextensions.k8s.io/v1beta1",
    "apiextensions.k8s.io/v1",
];

/// Helm's install order of resource kinds.
pub const INSTALL_ORDER: &[&str] = &[
    "PriorityClass",
    "Namespace",
    "NetworkPolicy",
    "ResourceQuota",
    "LimitRange",
    "PodSecurityPolicy",
    "PodDisruptionBudget",
    "ServiceAccount",
    "Secret",
    "SecretList",
    "ConfigMap",
    "StorageClass",
    "PersistentVolume",
    "PersistentVolumeClaim",
    "CustomResourceDefinition",
    "ClusterRole",
    "ClusterRoleList",
    "ClusterRoleBinding",
    "ClusterRoleBindingList",
    "Role",
    "RoleList",
    "RoleBinding",
    "RoleBindingList",
    "Service",
    "DaemonSet",
    "Pod",
    "ReplicationController",
    "ReplicaSet",
    "Deployment",
    "HorizontalPodAutoscaler",
    "StatefulSet",
    "Job",
    "CronJob",
    "IngressClass",
    "Ingress",
    "APIService",
];

const HOOK_EVENTS: &[&str] = &[
    "pre-install",
    "post-install",
    "pre-delete",
    "post-delete",
    "pre-upgrade",
    "post-upgrade",
    "pre-rollback",
    "post-rollback",
    "test",
    "test-success",
];

/// The `lookup` function: `(apiVersion, kind, namespace, name)` to an
/// object (or list) as JSON. Without one, `lookup` returns an empty map.
pub type LookupFn =
    Arc<dyn Fn(&str, &str, &str, &str) -> Result<serde_json::Value, String> + Send + Sync>;

/// Release settings for a render (`helm template` flags).
#[derive(Clone)]
pub struct ReleaseOptions {
    pub name: String,
    pub namespace: String,
    /// User values (`-f`/`--set`), merged over chart defaults.
    pub values: serde_json::Value,
    /// Kubernetes version (`--kube-version`); default [`DEFAULT_KUBE_VERSION`].
    pub kube_version: Option<String>,
    /// Extra API versions (`--api-versions`), added to the defaults.
    pub api_versions: Vec<String>,
    pub is_upgrade: bool,
    pub revision: i64,
    /// Emit `crds/` files first (`--include-crds`).
    pub include_crds: bool,
    /// Skip `values.schema.json` validation (`--skip-schema-validation`).
    pub skip_schema_validation: bool,
    pub lookup: Option<LookupFn>,
}

impl std::fmt::Debug for ReleaseOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReleaseOptions")
            .field("name", &self.name)
            .field("namespace", &self.namespace)
            .field("kube_version", &self.kube_version)
            .field("api_versions", &self.api_versions)
            .field("is_upgrade", &self.is_upgrade)
            .field("revision", &self.revision)
            .field("include_crds", &self.include_crds)
            .field("skip_schema_validation", &self.skip_schema_validation)
            .finish_non_exhaustive()
    }
}

impl Default for ReleaseOptions {
    fn default() -> Self {
        Self {
            name: "release-name".into(),
            namespace: "default".into(),
            values: serde_json::Value::Object(serde_json::Map::new()),
            kube_version: None,
            api_versions: Vec::new(),
            is_upgrade: false,
            revision: 1,
            include_crds: false,
            skip_schema_validation: false,
            lookup: None,
        }
    }
}

impl ReleaseOptions {
    pub fn new(name: impl Into<String>, namespace: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            namespace: namespace.into(),
            ..Self::default()
        }
    }
}

/// One rendered YAML document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// Template path, e.g. `mychart/templates/service.yaml`.
    pub source: String,
    pub content: String,
    pub kind: String,
    pub name: String,
}

/// A rendered hook (a document annotated with `helm.sh/hook`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hook {
    pub source: String,
    pub content: String,
    pub kind: String,
    pub name: String,
    pub events: Vec<String>,
    pub weight: i64,
    pub delete_policies: Vec<String>,
}

/// The result of rendering a chart.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rendered {
    /// `crds/` files (only with [`ReleaseOptions::include_crds`]).
    pub crds: Vec<Manifest>,
    /// Non-hook documents in install order.
    pub manifests: Vec<Manifest>,
    /// The root chart's rendered `NOTES.txt`.
    pub notes: Option<String>,
    /// Hook documents in install order.
    pub hooks: Vec<Hook>,
}

impl Rendered {
    /// The text `helm template` prints (CRDs, manifests, then hooks).
    pub fn to_template_output(&self) -> String {
        let mut b = String::new();
        for m in self.crds.iter().chain(&self.manifests) {
            let _ = write!(b, "---\n# Source: {}\n{}\n", m.source, m.content);
        }
        let mut out = b.trim().to_string();
        out.push('\n');
        for h in &self.hooks {
            let _ = write!(out, "---\n# Source: {}\n{}\n", h.source, h.content);
        }
        out
    }
}

/// `toYaml`: YAML without the trailing newline; `""` on error.
pub(crate) fn to_yaml_trimmed(v: &Value) -> String {
    yaml::to_yaml(v)
        .map(|s| s.strip_suffix('\n').map(str::to_string).unwrap_or(s))
        .unwrap_or_default()
}

fn parse_kube_version(v: &str) -> Result<KubeVersion> {
    let sv = kiti_gotmpl::semver::Version::parse(v).map_err(|e| Error::Values {
        message: format!("invalid kube version {v:?}: {e}"),
    })?;
    Ok(KubeVersion {
        version: format!("v{sv}"),
        major: sv.major.to_string(),
        minor: sv.minor.to_string(),
    })
}

fn metadata_value(md: &Metadata, is_root: bool) -> Value {
    let s = |x: &str| Value::from(x);
    let list = |v: &[String]| {
        Value::from(
            v.iter()
                .map(|x| Value::from(x.as_str()))
                .collect::<Vec<_>>(),
        )
    };
    let mut m = Map::new();
    m.insert("Name".into(), s(&md.name));
    m.insert("Home".into(), s(&md.home));
    m.insert("Sources".into(), list(&md.sources));
    m.insert("Version".into(), s(&md.version));
    m.insert("Description".into(), s(&md.description));
    m.insert("Keywords".into(), list(&md.keywords));
    m.insert(
        "Maintainers".into(),
        Value::from(
            md.maintainers
                .iter()
                .map(|x| {
                    let mut mm = Map::new();
                    mm.insert("Name".into(), s(&x.name));
                    mm.insert("Email".into(), s(&x.email));
                    mm.insert("URL".into(), s(&x.url));
                    Value::from(mm)
                })
                .collect::<Vec<_>>(),
        ),
    );
    m.insert("Icon".into(), s(&md.icon));
    m.insert("APIVersion".into(), s(&md.api_version));
    m.insert("Condition".into(), s(&md.condition));
    m.insert("Tags".into(), s(&md.tags));
    m.insert("AppVersion".into(), s(&md.app_version));
    m.insert("Deprecated".into(), Value::Bool(md.deprecated));
    m.insert(
        "Annotations".into(),
        Value::from(
            md.annotations
                .iter()
                .map(|(k, v)| (k.clone(), Value::from(v.as_str())))
                .collect::<Map>(),
        ),
    );
    m.insert("KubeVersion".into(), s(&md.kube_version));
    m.insert(
        "Dependencies".into(),
        Value::from(
            md.dependencies
                .iter()
                .map(|d| {
                    let mut dm = Map::new();
                    dm.insert("Name".into(), s(&d.name));
                    dm.insert("Version".into(), s(&d.version));
                    dm.insert("Repository".into(), s(&d.repository));
                    dm.insert("Condition".into(), s(&d.condition));
                    dm.insert("Tags".into(), list(&d.tags));
                    dm.insert("Enabled".into(), Value::Bool(d.enabled));
                    dm.insert(
                        "ImportValues".into(),
                        Value::from(
                            d.import_values
                                .iter()
                                .map(Value::from_json)
                                .collect::<Vec<_>>(),
                        ),
                    );
                    dm.insert("Alias".into(), s(&d.alias));
                    Value::from(dm)
                })
                .collect::<Vec<_>>(),
        ),
    );
    m.insert("Type".into(), s(&md.chart_type));
    m.insert("IsRoot".into(), Value::Bool(is_root));
    Value::from(m)
}

struct Renderable {
    src: String,
    vals: Value,
    base_path: String,
}

fn rec_all_tpls(
    node: &Node<'_>,
    full_path: &str,
    is_root: bool,
    parent: &Value,
    out: &mut BTreeMap<String, Renderable>,
) -> Value {
    let subcharts = Value::new_map();
    let mut next = Map::new();
    next.insert("Chart".into(), metadata_value(&node.meta, is_root));
    next.insert(
        "Files".into(),
        Value::object(Files::new(node.chart.files.clone())),
    );
    next.insert("Release".into(), parent.get("Release").unwrap_or_default());
    next.insert(
        "Capabilities".into(),
        parent.get("Capabilities").unwrap_or_default(),
    );
    let vals = if is_root {
        parent.get("Values").unwrap_or_else(Value::new_map)
    } else {
        values::table(parent, &format!("Values.{}", node.name())).unwrap_or_else(Value::new_map)
    };
    next.insert("Values".into(), vals);
    next.insert("Subcharts".into(), subcharts.clone());
    let next = Value::from(next);
    for child in &node.deps {
        let child_path = format!("{full_path}/charts/{}", child.name());
        let v = rec_all_tpls(child, &child_path, false, &next, out);
        subcharts
            .as_map()
            .expect("map")
            .borrow_mut()
            .insert(child.name().to_string(), v);
    }
    let library = node.meta.chart_type == "library";
    for t in node.chart.templates.iter() {
        let base = t.name.rsplit('/').next().unwrap_or(&t.name);
        if library && !base.starts_with('_') {
            continue;
        }
        out.insert(
            crate::chart::clean_path(&format!("{full_path}/{}", t.name)),
            Renderable {
                src: String::from_utf8_lossy(&t.data).into_owned(),
                vals: next.clone(),
                base_path: format!("{full_path}/templates"),
            },
        );
    }
    next
}

/// Helm's `sortTemplates`: deepest paths first, then reverse lexical.
fn sort_templates(keys: &mut [String]) {
    keys.sort_by(|a, b| {
        let (ca, cb) = (a.matches('/').count(), b.matches('/').count());
        cb.cmp(&ca).then_with(|| b.cmp(a))
    });
}

fn wrap_template_err(e: kiti_gotmpl::Error) -> FuncError {
    if let Some(m) = e.fail_message() {
        return FuncError::Fail(m.to_string());
    }
    FuncError::Template(Box::new(e))
}

fn sarg(a: &[Value], i: usize) -> String {
    match a.get(i) {
        Some(Value::String(s)) => s.to_string(),
        Some(Value::Nil) | None => String::new(),
        Some(v) => kiti_gotmpl::gofmt::sprint_value(v),
    }
}

fn want_args(name: &str, a: &[Value], n: usize) -> Result<(), FuncError> {
    if a.len() == n {
        Ok(())
    } else {
        Err(FuncError::args(format!(
            "wrong number of args for {name}: want {n} got {}",
            a.len()
        )))
    }
}

fn string_arg(name: &str, a: &[Value], i: usize) -> Result<String, FuncError> {
    match a.get(i) {
        Some(Value::String(s)) => Ok(s.to_string()),
        Some(v) => Err(FuncError::args(format!(
            "wrong type for value; expected string; got {}",
            if v.is_nil() {
                "<nil>".into()
            } else {
                v.type_name()
            }
        ))),
        None => Err(FuncError::args(format!(
            "wrong number of args for {name}: want 1 got 0"
        ))),
    }
}

fn error_map(msg: String) -> Value {
    let mut m = Map::new();
    m.insert("Error".into(), Value::from(msg));
    Value::from(m)
}

fn yaml_json_error(e: &yaml::YamlError) -> String {
    format!("error converting YAML to JSON: {e}")
}

/// Register Helm's functions on top of sprig.
fn helm_funcs(t: &mut Templates, lookup: Option<LookupFn>) {
    t.remove_func("env");
    t.remove_func("expandenv");
    t.add_func("toYaml", |_, a| {
        want_args("toYaml", a, 1)?;
        Ok(Value::from(to_yaml_trimmed(&a[0])))
    });
    t.add_func("toYamlPretty", |_, a| {
        want_args("toYamlPretty", a, 1)?;
        Ok(Value::from(
            yaml::to_yaml_pretty(&a[0])
                .map(|s| s.strip_suffix('\n').map(str::to_string).unwrap_or(s))
                .unwrap_or_default(),
        ))
    });
    t.add_func("fromYaml", |_, a| {
        let s = string_arg("fromYaml", a, 0)?;
        Ok(match yaml::from_yaml(&s) {
            Ok(Value::Nil) => Value::new_map(),
            Ok(v @ Value::Map(_)) => v,
            Ok(other) => error_map(format!(
                "error unmarshaling JSON: while decoding JSON: json: cannot unmarshal {} into Go value of type map[string]interface {{}}",
                json_kind(&other)
            )),
            Err(e) => error_map(yaml_json_error(&e)),
        })
    });
    t.add_func("fromYamlArray", |_, a| {
        let s = string_arg("fromYamlArray", a, 0)?;
        Ok(match yaml::from_yaml(&s) {
            Ok(Value::Nil) => Value::from(Vec::new()),
            Ok(v @ Value::List(_)) => v,
            Ok(other) => Value::from(vec![Value::from(format!(
                "error unmarshaling JSON: while decoding JSON: json: cannot unmarshal {} into Go value of type []interface {{}}",
                json_kind(&other)
            ))]),
            Err(e) => Value::from(vec![Value::from(yaml_json_error(&e))]),
        })
    });
    t.add_func("toJson", |_, a| {
        want_args("toJson", a, 1)?;
        Ok(Value::from(json::marshal(&a[0]).unwrap_or_default()))
    });
    t.add_func("fromJson", |_, a| {
        let s = string_arg("fromJson", a, 0)?;
        Ok(match json::unmarshal(&s) {
            Ok(v @ Value::Map(_)) => v,
            Ok(Value::Nil) => Value::new_map(),
            Ok(other) => error_map(format!(
                "json: cannot unmarshal {} into Go value of type map[string]interface {{}}",
                json_kind(&other)
            )),
            Err(e) => error_map(e),
        })
    });
    t.add_func("fromJsonArray", |_, a| {
        let s = string_arg("fromJsonArray", a, 0)?;
        Ok(match json::unmarshal(&s) {
            Ok(v @ Value::List(_)) => v,
            Ok(Value::Nil) => Value::from(Vec::new()),
            Ok(other) => Value::from(vec![Value::from(format!(
                "json: cannot unmarshal {} into Go value of type []interface {{}}",
                json_kind(&other)
            ))]),
            Err(e) => Value::from(vec![Value::from(e)]),
        })
    });
    t.add_func("toToml", |_, a| {
        want_args("toToml", a, 1)?;
        Ok(Value::from(toml::to_toml(&a[0])))
    });
    t.add_func("fromToml", |_, _| {
        Ok(error_map("fromToml is not supported by kiti".into()))
    });
    t.add_func("include", |ctx: &mut Ctx<'_>, a| {
        want_args("include", a, 2)?;
        let name = string_arg("include", a, 0)?;
        ctx.execute_template(&name, &a[1])
            .map(Value::from)
            .map_err(wrap_template_err)
    });
    t.add_func("tpl", |ctx: &mut Ctx<'_>, a| {
        want_args("tpl", a, 2)?;
        let src = string_arg("tpl", a, 0)?;
        match ctx.execute_source("gotpl", &src, &a[1]) {
            Ok(s) => Ok(Value::from(s.replace("<no value>", ""))),
            Err(e) => {
                if let Some(m) = e.fail_message() {
                    return Err(FuncError::Fail(m.to_string()));
                }
                Err(FuncError::msg(format!(
                    "error during tpl function execution for {src:?}: {e}"
                )))
            }
        }
    });
    t.add_func("required", |_, a| {
        want_args("required", a, 2)?;
        let warn = sarg(a, 0);
        match &a[1] {
            Value::Nil => Err(FuncError::Fail(warn)),
            Value::String(s) if s.is_empty() => Err(FuncError::Fail(warn)),
            v => Ok(v.clone()),
        }
    });
    t.add_func("fail", |_, a| {
        want_args("fail", a, 1)?;
        Err(FuncError::Fail(sarg(a, 0)))
    });
    t.add_func("getHostByName", |_, _| Ok(Value::from("")));
    t.add_func("lookup", move |_, a| {
        want_args("lookup", a, 4)?;
        let args: Vec<String> = (0..4).map(|i| sarg(a, i)).collect();
        match &lookup {
            None => Ok(Value::new_map()),
            Some(f) => f(&args[0], &args[1], &args[2], &args[3])
                .map(|v| Value::from_json(&crate::chart::normalize_numbers(v)))
                .map_err(FuncError::msg),
        }
    });
}

fn json_kind(v: &Value) -> &'static str {
    match v {
        Value::List(_) => "array",
        Value::String(_) => "string",
        Value::Bool(_) => "bool",
        Value::Float(_) | Value::Int(_) => "number",
        _ => "object",
    }
}

/// Split a Go-style error string the way Helm's `cleanup*Error` does.
fn helm_location(msg: &str) -> (String, String) {
    let tokens: Vec<&str> = msg.split(": ").collect();
    let location = tokens.get(1).copied().unwrap_or_default().to_string();
    let last = tokens.last().copied().unwrap_or_default().to_string();
    (location, last)
}

/// Render every template of `chart` (Helm's `engine.Render`), keyed by
/// template path, before notes and manifest processing.
fn render_files(
    root: &Node<'_>,
    top: &Value,
    lookup: Option<LookupFn>,
) -> Result<BTreeMap<String, String>> {
    let mut tpls = BTreeMap::new();
    rec_all_tpls(root, root.name(), true, top, &mut tpls);
    let mut keys: Vec<String> = tpls.keys().cloned().collect();
    sort_templates(&mut keys);

    let mut set = Templates::with_sprig();
    set.set_name("gotpl");
    set.set_missing_key(MissingKey::Zero);
    helm_funcs(&mut set, lookup);
    for k in &keys {
        if let Err(e) = set.parse(k, &tpls[k].src) {
            let (location, message) = helm_location(&e.to_string());
            return Err(Error::Parse {
                location,
                message,
                source: e,
            });
        }
    }
    let mut out = BTreeMap::new();
    for k in &keys {
        let base = k.rsplit('/').next().unwrap_or(k);
        if base.starts_with('_') {
            continue;
        }
        let r = &tpls[k];
        let mut tm = Map::new();
        tm.insert("Name".into(), Value::from(k.as_str()));
        tm.insert("BasePath".into(), Value::from(r.base_path.as_str()));
        if let Some(m) = r.vals.as_map() {
            m.borrow_mut().insert("Template".into(), Value::from(tm));
        }
        match set.execute(k, &r.vals) {
            Ok(s) => {
                out.insert(k.clone(), s.replace("<no value>", ""));
            }
            Err(e) => {
                if let Some(m) = e.fail_message() {
                    let location = e.location().unwrap_or_else(|| k.clone());
                    return Err(Error::Fail {
                        location,
                        message: m.to_string(),
                        source: e,
                    });
                }
                return Err(Error::Template(e));
            }
        }
    }
    Ok(out)
}

struct Head {
    kind: String,
    name: String,
    annotations: Option<BTreeMap<String, String>>,
}

fn simple_head(source: &str, doc: &str) -> Result<Head> {
    let bad = |message: String| Error::Manifest {
        source_path: source.to_string(),
        message,
    };
    let v = yaml::from_yaml(doc).map_err(|e| bad(yaml_json_error(&e)))?;
    let v = match v {
        Value::Nil => Value::new_map(),
        m @ Value::Map(_) => m,
        other => {
            return Err(bad(format!(
                "error unmarshaling JSON: while decoding JSON: json: cannot unmarshal {} into Go value of type releaseutil.SimpleHead",
                json_kind(&other)
            )));
        }
    };
    let s = |v: Option<Value>, field: &str| -> Result<String> {
        match v {
            None | Some(Value::Nil) => Ok(String::new()),
            Some(Value::String(ref s)) => Ok(s.to_string()),
            Some(other) => Err(bad(format!(
                "error unmarshaling JSON: while decoding JSON: json: cannot unmarshal {} into Go struct field SimpleHead.{field} of type string",
                json_kind(&other)
            ))),
        }
    };
    let kind = s(v.get("kind"), "kind")?;
    let meta = v.get("metadata");
    let (name, annotations) = match meta {
        Some(m @ Value::Map(_)) => {
            let name = s(m.get("name"), "metadata.name")?;
            let ann = match m.get("annotations") {
                Some(Value::Map(ref a)) => {
                    let mut out = BTreeMap::new();
                    for (k, v) in a.borrow().iter() {
                        out.insert(k.clone(), s(Some(v.clone()), "metadata.annotations")?);
                    }
                    Some(out)
                }
                _ => None,
            };
            (name, ann)
        }
        _ => (String::new(), None),
    };
    Ok(Head {
        kind,
        name,
        annotations,
    })
}

/// Helm's `SplitManifests`.
fn split_manifests(content: &str) -> Vec<String> {
    static SEP: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?:^|\s*\n)---\s*").expect("regex"));
    SEP.split(content.trim())
        .filter(|d| !d.is_empty())
        .map(|d| d.trim().to_string())
        .collect()
}

fn kind_rank(kind: &str) -> Option<usize> {
    INSTALL_ORDER.iter().position(|k| *k == kind)
}

fn less_by_kind(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (kind_rank(a), kind_rank(b)) {
        (None, None) => a.cmp(b),
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => x.cmp(&y),
    }
}

fn sort_manifests(files: &BTreeMap<String, String>) -> Result<(Vec<Hook>, Vec<Manifest>)> {
    let mut hooks = Vec::new();
    let mut generic = Vec::new();
    for (path, content) in files {
        let base = path.rsplit('/').next().unwrap_or(path);
        if base.starts_with('_') || content.trim().is_empty() {
            continue;
        }
        for doc in split_manifests(content) {
            let head = simple_head(path, &doc)?;
            let hook_types = head
                .annotations
                .as_ref()
                .filter(|a| !a.is_empty())
                .and_then(|a| a.get("helm.sh/hook").cloned());
            let Some(hook_types) = hook_types else {
                generic.push(Manifest {
                    source: path.clone(),
                    content: doc,
                    kind: head.kind,
                    name: head.name,
                });
                continue;
            };
            let ann = head.annotations.as_ref().expect("annotations");
            let mut events = Vec::new();
            let mut unknown = false;
            for t in hook_types.split(',') {
                let t = t.trim().to_lowercase();
                if HOOK_EVENTS.contains(&t.as_str()) {
                    events.push(t);
                } else {
                    unknown = true;
                    break;
                }
            }
            if unknown {
                continue;
            }
            let weight = ann
                .get("helm.sh/hook-weight")
                .and_then(|w| w.parse::<i64>().ok())
                .unwrap_or(0);
            let delete_policies = ann
                .get("helm.sh/hook-delete-policy")
                .map(|d| d.split(',').map(|p| p.trim().to_lowercase()).collect())
                .unwrap_or_default();
            hooks.push(Hook {
                source: path.clone(),
                content: doc,
                kind: head.kind,
                name: head.name,
                events,
                weight,
                delete_policies,
            });
        }
    }
    generic.sort_by(|a, b| less_by_kind(&a.kind, &b.kind));
    hooks.sort_by(|a, b| less_by_kind(&a.kind, &b.kind));
    Ok((hooks, generic))
}

fn crd_objects(node: &Node<'_>, full_path: &str, out: &mut Vec<Manifest>) {
    for f in node.chart.files.iter() {
        let ext_ok = [".yaml", ".yml", ".json"]
            .iter()
            .any(|e| f.name.ends_with(e));
        if f.name.starts_with("crds/") && ext_ok {
            out.push(Manifest {
                source: format!("{full_path}/{}", f.name),
                content: String::from_utf8_lossy(&f.data).into_owned(),
                kind: "CustomResourceDefinition".into(),
                name: String::new(),
            });
        }
    }
    for d in &node.deps {
        crd_objects(d, &format!("{full_path}/charts/{}", d.name()), out);
    }
}

/// Helm's `ValidateAgainstSchema`: each chart's schema against its own
/// section of the coalesced values.
fn validate_schemas(node: &Node<'_>, vals: &Value, report: &mut String) -> Result<()> {
    if let Some(schema) = &node.chart.schema {
        let violations = crate::schema::validate(schema, &vals.to_json()).map_err(Error::values)?;
        if !violations.is_empty() {
            let _ = writeln!(report, "{}:", node.name());
            for v in violations {
                let _ = writeln!(report, "- at '{}': {}", v.path, v.message);
            }
        }
    }
    for d in &node.deps {
        let sub = vals.get(d.name()).unwrap_or_else(Value::new_map);
        validate_schemas(d, &sub, report)?;
    }
    Ok(())
}

/// Render `chart` like `helm template`.
///
/// On a thread of its own, whose stack fits what the template engine allows a
/// chart to nest.
pub fn render(chart: &Chart, opts: &ReleaseOptions) -> Result<Rendered> {
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .name("render".into())
            .stack_size(kiti_gotmpl::nesting::STACK_SIZE)
            .spawn_scoped(s, || render_here(chart, opts))
            .map_err(|e| Error::load(format!("cannot start a thread to render the chart: {e}")))?
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

fn render_here(chart: &Chart, opts: &ReleaseOptions) -> Result<Rendered> {
    let user = match crate::chart::normalize_numbers(opts.values.clone()) {
        serde_json::Value::Null => serde_json::Value::Object(serde_json::Map::new()),
        v @ serde_json::Value::Object(_) => v,
        _ => return Err(Error::values("release values must be a map")),
    };
    let user = Value::from_json(&user);
    let mut root = Node::new(chart);
    values::check_dependencies(&root)?;
    values::process_dependencies(&mut root, &user)?;
    let vals = values::coalesce_values(&root, &user)?;
    if !opts.skip_schema_validation {
        let mut report = String::new();
        validate_schemas(&root, &vals, &mut report)?;
        if !report.is_empty() {
            return Err(Error::Schema { report });
        }
    }

    let kube = parse_kube_version(opts.kube_version.as_deref().unwrap_or(DEFAULT_KUBE_VERSION))?;
    if !root.meta.kube_version.is_empty()
        && !kiti_gotmpl::semver::matches(&root.meta.kube_version, &kube.version).unwrap_or(false)
    {
        return Err(Error::KubeVersion {
            required: root.meta.kube_version.clone(),
            actual: kube.version,
        });
    }
    let mut apis: Vec<String> = DEFAULT_API_VERSIONS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    apis.extend(opts.api_versions.iter().cloned());

    let mut caps = Map::new();
    caps.insert("KubeVersion".into(), Value::object(kube));
    caps.insert("APIVersions".into(), Value::object(VersionSet(apis)));
    let mut helm = Map::new();
    helm.insert("Version".into(), Value::from("v3.19.0"));
    helm.insert("GitCommit".into(), Value::from(""));
    helm.insert("GitTreeState".into(), Value::from(""));
    helm.insert("GoVersion".into(), Value::from(""));
    caps.insert("HelmVersion".into(), Value::from(helm));

    let mut release = Map::new();
    release.insert("Name".into(), Value::from(opts.name.as_str()));
    release.insert("Namespace".into(), Value::from(opts.namespace.as_str()));
    release.insert("IsUpgrade".into(), Value::Bool(opts.is_upgrade));
    release.insert("IsInstall".into(), Value::Bool(!opts.is_upgrade));
    release.insert("Revision".into(), Value::Int(opts.revision));
    release.insert("Service".into(), Value::from("Helm"));

    let mut top = Map::new();
    top.insert("Chart".into(), metadata_value(&root.meta, true));
    top.insert("Capabilities".into(), Value::from(caps));
    top.insert("Release".into(), Value::from(release));
    top.insert("Values".into(), vals);
    let top = Value::from(top);

    let mut files = render_files(&root, &top, opts.lookup.clone())?;
    let notes_key = format!("{}/templates/NOTES.txt", root.name());
    let notes = files.get(&notes_key).cloned();
    files.retain(|k, _| !k.ends_with("NOTES.txt"));
    let (hooks, manifests) = sort_manifests(&files)?;
    let mut crds = Vec::new();
    if opts.include_crds {
        crd_objects(&root, root.name(), &mut crds);
    }
    Ok(Rendered {
        crds,
        manifests,
        notes,
        hooks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_like_helm() {
        assert_eq!(
            split_manifests("---\na: 1\n---\n\nb: 2\n---   \n"),
            vec!["a: 1", "b: 2"]
        );
        assert_eq!(split_manifests("a: 1\n--- \n# c\n"), vec!["a: 1", "# c"]);
    }

    #[test]
    fn template_order() {
        let mut k = vec![
            "a/templates/x".to_string(),
            "a/charts/b/templates/y".into(),
            "a/templates/z".into(),
        ];
        sort_templates(&mut k);
        assert_eq!(
            k,
            vec!["a/charts/b/templates/y", "a/templates/z", "a/templates/x"]
        );
    }
}

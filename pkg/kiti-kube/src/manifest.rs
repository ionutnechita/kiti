// SPDX-License-Identifier: Apache-2.0
//! Manifest parsing, object references, labels and apply ordering.

use std::{collections::BTreeMap, fmt};

use kube::{
    api::{DynamicObject, GroupVersionKind},
    core::TypeMeta,
};
use serde::{Deserialize, Serialize};

use crate::KubeError;

/// Label set on every object kiti applies.
pub const MANAGED_BY_LABEL: &str = "app.kubernetes.io/managed-by";
/// Value of [`MANAGED_BY_LABEL`].
pub const MANAGED_BY_VALUE: &str = "kiti";
/// Label naming the inventory (apply set) an object belongs to.
pub const INVENTORY_LABEL: &str = "kiti.dev/inventory";

/// A reference to one Kubernetes object: group/version/kind plus namespace and name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ObjectRef {
    /// API group, empty for the core group.
    #[serde(default)]
    pub group: String,
    /// API version within the group.
    pub version: String,
    /// Kind, e.g. `Deployment`.
    pub kind: String,
    /// Namespace, `None` for cluster-scoped objects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    /// Object name.
    pub name: String,
}

impl ObjectRef {
    /// Builds a reference.
    pub fn new(api_version: &str, kind: &str, namespace: Option<&str>, name: &str) -> Self {
        let (group, version) = split_api_version(api_version);
        Self {
            group: group.to_owned(),
            version: version.to_owned(),
            kind: kind.to_owned(),
            namespace: namespace.map(str::to_owned),
            name: name.to_owned(),
        }
    }

    /// Reference to a dynamic object; fails when `apiVersion`, `kind` or `metadata.name` is missing.
    pub fn from_object(obj: &DynamicObject) -> Result<Self, KubeError> {
        let types = obj.types.as_ref().ok_or_else(|| KubeError::InvalidObject {
            object: describe_partial(obj),
            reason: "missing apiVersion/kind".into(),
        })?;
        let name = obj
            .metadata
            .name
            .as_deref()
            .ok_or_else(|| KubeError::InvalidObject {
                object: describe_partial(obj),
                reason: "missing metadata.name (generateName is not supported by apply)".into(),
            })?;
        Ok(Self::new(
            &types.api_version,
            &types.kind,
            obj.metadata.namespace.as_deref(),
            name,
        ))
    }

    /// `apiVersion` string (`v1`, `apps/v1`).
    pub fn api_version(&self) -> String {
        if self.group.is_empty() {
            self.version.clone()
        } else {
            format!("{}/{}", self.group, self.version)
        }
    }

    /// Group/version/kind of the referenced object.
    pub fn gvk(&self) -> GroupVersionKind {
        GroupVersionKind::gvk(&self.group, &self.version, &self.kind)
    }

    pub(crate) fn is_namespace(&self) -> bool {
        self.group.is_empty() && self.kind == "Namespace"
    }

    pub(crate) fn is_crd(&self) -> bool {
        self.group == "apiextensions.k8s.io" && self.kind == "CustomResourceDefinition"
    }
}

impl fmt::Display for ObjectRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} ", self.api_version(), self.kind)?;
        match &self.namespace {
            Some(ns) => write!(f, "{ns}/{}", self.name),
            None => f.write_str(&self.name),
        }
    }
}

fn split_api_version(api_version: &str) -> (&str, &str) {
    api_version.rsplit_once('/').unwrap_or(("", api_version))
}

fn describe_partial(obj: &DynamicObject) -> String {
    let (av, kind) = obj
        .types
        .as_ref()
        .map_or(("?", "?"), |t| (t.api_version.as_str(), t.kind.as_str()));
    format!(
        "{av} {kind} {}",
        obj.metadata.name.as_deref().unwrap_or("<unnamed>")
    )
}

/// Parses a manifest stream: multi-document YAML (`---` separated) or JSON
/// (one object, an array of objects, or a `kind: *List` with `items`).
///
/// `List` kinds are expanded, empty documents are skipped, and every object
/// must carry `apiVersion`, `kind` and `metadata.name`. `source_name` only
/// appears in error messages.
pub fn parse_manifests(text: &str, source_name: &str) -> Result<Vec<DynamicObject>, KubeError> {
    let err = |document: usize, reason: String| KubeError::Manifest {
        source_name: source_name.to_owned(),
        document,
        reason,
    };
    let trimmed = text.trim_start();
    let docs: Vec<serde_json::Value> = if trimmed.starts_with('{') || trimmed.starts_with('[') {
        let value: serde_json::Value =
            serde_json::from_str(text).map_err(|e| err(0, e.to_string()))?;
        match value {
            serde_json::Value::Array(items) => items,
            other => vec![other],
        }
    } else {
        let mut docs = Vec::new();
        for (i, de) in serde_norway::Deserializer::from_str(text).enumerate() {
            let mut value =
                serde_json::Value::deserialize(de).map_err(|e| err(i, e.to_string()))?;
            octal_modes(&mut value);
            docs.push(value);
        }
        docs
    };

    let mut out = Vec::new();
    for (i, doc) in docs.into_iter().enumerate() {
        expand(doc, &mut out).map_err(|reason| err(i, reason))?;
    }
    Ok(out)
}

/// File modes written as YAML 1.1 octal (`defaultMode: 0555`), as charts
/// rendered for Go's YAML parser do, read back as numbers: YAML 1.2 leaves
/// them strings, which the API server rejects. Only `defaultMode`, and
/// `mode` next to `path` (volume items), are touched.
fn octal_modes(v: &mut serde_json::Value) {
    fn octal(s: &str) -> Option<u64> {
        let digits = s.strip_prefix('0').filter(|d| !d.is_empty())?;
        u64::from_str_radix(digits, 8).ok()
    }
    match v {
        serde_json::Value::Object(map) => {
            let item = map.contains_key("path");
            for (k, child) in map.iter_mut() {
                if (k == "defaultMode" || (k == "mode" && item))
                    && let Some(n) = child.as_str().and_then(octal)
                {
                    *child = n.into();
                } else {
                    octal_modes(child);
                }
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(octal_modes),
        _ => {}
    }
}

fn expand(doc: serde_json::Value, out: &mut Vec<DynamicObject>) -> Result<(), String> {
    match doc {
        serde_json::Value::Null => Ok(()),
        serde_json::Value::Object(map) if map.is_empty() => Ok(()),
        serde_json::Value::Object(mut map) => {
            let is_list = map
                .get("kind")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|k| k.ends_with("List"))
                && map.get("items").is_some_and(serde_json::Value::is_array);
            if is_list {
                let Some(serde_json::Value::Array(items)) = map.remove("items") else {
                    unreachable!("checked above");
                };
                for item in items {
                    expand(item, out)?;
                }
                return Ok(());
            }
            let obj: DynamicObject = serde_json::from_value(serde_json::Value::Object(map))
                .map_err(|e| format!("not a Kubernetes object: {e}"))?;
            match &obj.types {
                Some(TypeMeta { api_version, kind })
                    if !api_version.is_empty() && !kind.is_empty() => {}
                _ => return Err("missing apiVersion or kind".into()),
            }
            if obj.metadata.name.as_deref().is_none_or(str::is_empty) {
                return Err(format!(
                    "{} has no metadata.name",
                    obj.types.as_ref().map_or("object", |t| t.kind.as_str())
                ));
            }
            out.push(obj);
            Ok(())
        }
        other => Err(format!("expected a mapping, found {}", json_type(&other))),
    }
}

fn json_type(v: &serde_json::Value) -> &'static str {
    match v {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "a boolean",
        serde_json::Value::Number(_) => "a number",
        serde_json::Value::String(_) => "a string",
        serde_json::Value::Array(_) => "a sequence",
        serde_json::Value::Object(_) => "a mapping",
    }
}

/// Sets kiti's ownership labels on `obj`: always [`MANAGED_BY_LABEL`], and
/// [`INVENTORY_LABEL`] when `inventory` is given.
pub fn set_labels(obj: &mut DynamicObject, inventory: Option<&str>) {
    let labels = obj.metadata.labels.get_or_insert_with(BTreeMap::new);
    labels.insert(MANAGED_BY_LABEL.into(), MANAGED_BY_VALUE.into());
    if let Some(inv) = inventory {
        labels.insert(INVENTORY_LABEL.into(), inv.into());
    }
}

/// Apply tier of an object; lower tiers are applied first, deletion runs in reverse.
///
/// 0. `Namespace`
/// 1. `CustomResourceDefinition`
/// 2. other cluster-scoped kinds (`ClusterRole`, `StorageClass`, …)
/// 3. namespaced kinds
/// 4. custom resources (namespaced or not)
/// 5. admission webhook configurations
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// Namespaces.
    Namespace,
    /// `CustomResourceDefinitions`.
    Crd,
    /// Other cluster-scoped kinds.
    Cluster,
    /// Namespaced kinds.
    Namespaced,
    /// Custom resources (API groups outside Kubernetes'): applied after the
    /// operators that act on them, and deleted before them so that the
    /// operators can still clear their finalizers.
    Custom,
    /// `MutatingWebhookConfiguration`, `ValidatingWebhookConfiguration`:
    /// applied last, as their backends are usually in the same batch and
    /// not serving yet (a webhook that fails closed would refuse the rest),
    /// and deleted first.
    Webhook,
}

impl Tier {
    /// Tier of `r` given whether its kind is namespaced.
    pub fn of(r: &ObjectRef, namespaced: bool) -> Self {
        if r.is_namespace() {
            Self::Namespace
        } else if r.is_crd() {
            Self::Crd
        } else if r.group == "admissionregistration.k8s.io"
            && matches!(
                r.kind.as_str(),
                "MutatingWebhookConfiguration" | "ValidatingWebhookConfiguration"
            )
        {
            Self::Webhook
        } else if is_custom_group(&r.group) {
            Self::Custom
        } else if namespaced {
            Self::Namespaced
        } else {
            Self::Cluster
        }
    }
}

/// Whether `group` is not one of Kubernetes' own API groups (the core
/// group, dotless groups like `apps`, and `*.k8s.io`).
fn is_custom_group(group: &str) -> bool {
    group.contains('.') && !group.ends_with(".k8s.io")
}

/// Stable sort into apply order (see [`Tier`]); `namespaced` reports each ref's scope.
pub fn sort_for_apply<T>(items: &mut [T], key: impl Fn(&T) -> (&ObjectRef, bool)) {
    items.sort_by_key(|item| {
        let (r, namespaced) = key(item);
        Tier::of(r, namespaced)
    });
}

/// Validates an inventory name: a DNS-1123 label (lowercase alphanumerics and
/// `-`, at most 63 characters), so it is a valid label value and object name suffix.
pub fn validate_inventory_name(name: &str) -> Result<(), KubeError> {
    let fail = |reason| {
        Err(KubeError::InventoryName {
            name: name.to_owned(),
            reason,
        })
    };
    if name.is_empty() {
        return fail("must not be empty");
    }
    if name.len() > 63 {
        return fail("must be at most 63 characters");
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return fail("only lowercase letters, digits and `-` are allowed");
    }
    if name.starts_with('-') || name.ends_with('-') {
        return fail("must start and end with a letter or digit");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MULTI: &str = r"
apiVersion: v1
kind: Namespace
metadata:
  name: demo
---
# comment only
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: web
  namespace: demo
spec:
  replicas: 2
---
apiVersion: v1
kind: List
items:
  - apiVersion: v1
    kind: ConfigMap
    metadata: {name: a}
  - apiVersion: v1
    kind: ConfigMapList
    items:
      - apiVersion: v1
        kind: ConfigMap
        metadata: {name: b}
";

    fn refs(objs: &[DynamicObject]) -> Vec<String> {
        objs.iter()
            .map(|o| ObjectRef::from_object(o).unwrap().to_string())
            .collect()
    }

    #[test]
    fn parses_multi_document_yaml_and_lists() {
        let objs = parse_manifests(MULTI, "multi.yaml").unwrap();
        assert_eq!(
            refs(&objs),
            [
                "v1 Namespace demo",
                "apps/v1 Deployment demo/web",
                "v1 ConfigMap a",
                "v1 ConfigMap b",
            ]
        );
        assert_eq!(objs[1].data["spec"]["replicas"], 2);
    }

    #[test]
    fn parses_json_object_array_and_list() {
        let one = r#"{"apiVersion":"v1","kind":"Secret","metadata":{"name":"s"}}"#;
        assert_eq!(refs(&parse_manifests(one, "x").unwrap()), ["v1 Secret s"]);
        let arr = format!("[{one}, {one}]");
        assert_eq!(parse_manifests(&arr, "x").unwrap().len(), 2);
        let list = format!(r#"{{"apiVersion":"v1","kind":"List","items":[{one}]}}"#);
        assert_eq!(parse_manifests(&list, "x").unwrap().len(), 1);
    }

    #[test]
    fn empty_input_is_empty() {
        assert!(parse_manifests("", "x").unwrap().is_empty());
        assert!(parse_manifests("---\n---\n", "x").unwrap().is_empty());
    }

    #[test]
    fn rejects_objects_without_name_or_kind() {
        let err = parse_manifests("apiVersion: v1\nkind: ConfigMap\n", "cm.yaml").unwrap_err();
        assert!(
            matches!(&err, KubeError::Manifest { document: 0, .. }),
            "{err}"
        );
        assert!(err.to_string().contains("cm.yaml"));
        let err = parse_manifests("---\nmetadata: {name: x}\n", "x").unwrap_err();
        assert!(err.to_string().contains("apiVersion"), "{err}");
        let err = parse_manifests("a: 1\n---\n- 1\n", "x").unwrap_err();
        assert!(matches!(err, KubeError::Manifest { document: 0, .. }));
        let err = parse_manifests("---\n[1]\n", "x").unwrap_err();
        assert!(err.to_string().contains("expected a mapping"), "{err}");
    }

    #[test]
    fn reports_yaml_syntax_errors() {
        let err = parse_manifests("a: [\n", "bad.yaml").unwrap_err();
        assert!(matches!(err, KubeError::Manifest { .. }));
    }

    #[test]
    fn object_ref_display_and_gvk() {
        let r = ObjectRef::new("apps/v1", "Deployment", Some("demo"), "web");
        assert_eq!(r.group, "apps");
        assert_eq!(r.api_version(), "apps/v1");
        assert_eq!(r.gvk().kind, "Deployment");
        let core = ObjectRef::new("v1", "Namespace", None, "demo");
        assert_eq!(core.group, "");
        assert_eq!(core.to_string(), "v1 Namespace demo");
        assert!(core.is_namespace());
        let crd = ObjectRef::new(
            "apiextensions.k8s.io/v1",
            "CustomResourceDefinition",
            None,
            "x.y",
        );
        assert!(crd.is_crd());
    }

    #[test]
    fn object_ref_serializes_compactly() {
        let r = ObjectRef::new("v1", "Namespace", None, "demo");
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(
            json,
            r#"{"group":"","version":"v1","kind":"Namespace","name":"demo"}"#
        );
        let back: ObjectRef = serde_json::from_str(&json).unwrap();
        assert_eq!(back, r);
    }

    #[test]
    fn labels_are_added_and_preserved() {
        let mut objs = parse_manifests(
            "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: a\n  labels: {app: x}\n",
            "x",
        )
        .unwrap();
        set_labels(&mut objs[0], Some("core"));
        let labels = objs[0].metadata.labels.as_ref().unwrap();
        assert_eq!(labels["app"], "x");
        assert_eq!(labels[MANAGED_BY_LABEL], "kiti");
        assert_eq!(labels[INVENTORY_LABEL], "core");

        let mut plain = parse_manifests(
            "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: b}\n",
            "x",
        )
        .unwrap();
        set_labels(&mut plain[0], None);
        let labels = plain[0].metadata.labels.as_ref().unwrap();
        assert_eq!(labels.len(), 1);
        assert!(!labels.contains_key(INVENTORY_LABEL));
    }

    #[test]
    fn ordering_is_tiered_and_stable() {
        let mk = |av: &str, kind: &str, name: &str, namespaced: bool| {
            (ObjectRef::new(av, kind, None, name), namespaced)
        };
        let mut items = vec![
            mk("apps/v1", "Deployment", "web", true),
            mk("example.com/v1", "Widget", "w", true),
            mk("rbac.authorization.k8s.io/v1", "ClusterRole", "cr", false),
            mk("v1", "ConfigMap", "cfg", true),
            mk(
                "apiextensions.k8s.io/v1",
                "CustomResourceDefinition",
                "widgets",
                false,
            ),
            mk("v1", "Namespace", "b", false),
            mk("storage.k8s.io/v1", "StorageClass", "sc", false),
            mk(
                "admissionregistration.k8s.io/v1",
                "ValidatingWebhookConfiguration",
                "hook",
                false,
            ),
            mk("v1", "Namespace", "a", false),
        ];
        sort_for_apply(&mut items, |(r, ns)| (r, *ns));
        let names: Vec<_> = items.iter().map(|(r, _)| r.name.as_str()).collect();
        assert_eq!(
            names,
            ["b", "a", "widgets", "cr", "sc", "web", "cfg", "w", "hook"]
        );
    }

    #[test]
    fn inventory_names() {
        assert!(validate_inventory_name("core-services").is_ok());
        assert!(validate_inventory_name("a1").is_ok());
        for bad in ["", "Core", "a_b", "-a", "a-", "a.b", &"x".repeat(64)] {
            assert!(validate_inventory_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn yaml_octal_file_modes_become_numbers() {
        let text = "apiVersion: v1\nkind: Pod\nmetadata: {name: p}\nspec:\n  volumes:\n  \
                    - name: a\n    configMap:\n      name: c\n      defaultMode: 0555\n      \
                    items: [{key: k, path: p, mode: 0644}]\n  - name: b\n    secret: {defaultMode: 420}\n  \
                    containers: [{name: c, image: i, env: [{name: mode, value: '0555'}]}]\n";
        let o = parse_manifests(text, "t").unwrap();
        let v = serde_json::to_value(&o[0]).unwrap();
        let vols = &v["spec"]["volumes"];
        assert_eq!(vols[0]["configMap"]["defaultMode"], 365);
        assert_eq!(vols[0]["configMap"]["items"][0]["mode"], 420);
        assert_eq!(vols[1]["secret"]["defaultMode"], 420);
        assert_eq!(v["spec"]["containers"][0]["env"][0]["value"], "0555");
    }

    #[test]
    fn custom_resources_go_last_and_are_deleted_first() {
        let r = |group: &str, kind: &str, ns: Option<&str>| {
            let mut o = ObjectRef::new(&format!("{group}/v1"), kind, ns, "x");
            if group.is_empty() {
                o = ObjectRef::new("v1", kind, ns, "x");
            }
            o
        };
        let tier = |o: &ObjectRef| Tier::of(o, o.namespace.is_some());
        assert_eq!(
            tier(&r("monitoring.coreos.com", "Prometheus", Some("m"))),
            Tier::Custom
        );
        assert_eq!(
            tier(&r("cert-manager.io", "ClusterIssuer", None)),
            Tier::Custom
        );
        assert_eq!(tier(&r("apps", "Deployment", Some("m"))), Tier::Namespaced);
        assert_eq!(tier(&r("", "ConfigMap", Some("m"))), Tier::Namespaced);
        assert_eq!(
            tier(&r("rbac.authorization.k8s.io", "ClusterRole", None)),
            Tier::Cluster
        );
        assert_eq!(
            tier(&r("apiextensions.k8s.io", "CustomResourceDefinition", None)),
            Tier::Crd
        );
    }
}

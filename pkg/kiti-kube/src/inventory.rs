// SPDX-License-Identifier: Apache-2.0
//! Apply sets: labelled objects plus an inventory record, with prune.
//!
//! Every object of a set carries `app.kubernetes.io/managed-by: kiti` and
//! `kiti.dev/inventory: <name>`. The set's members are recorded in a
//! `ConfigMap` `kiti-inventory-<name>` (key `objects`, a JSON list of
//! [`ObjectRef`]s). A `ConfigMap` rather than a `Secret`: the record holds only
//! object references, nothing sensitive, so it stays readable with ordinary
//! RBAC and plain `kubectl get` while debugging, and no Secret read access is
//! needed just to prune.

use std::{collections::BTreeMap, time::Duration};

use k8s_openapi::api::core::v1::ConfigMap;
use kube::{
    Api,
    api::{DeleteParams, DynamicObject, ObjectMeta, Patch, PatchParams, PropagationPolicy},
};

use crate::{
    ApplyOptions, ApplyResult, KubeClient, KubeError, ObjectRef, WaitOptions,
    manifest::{
        INVENTORY_LABEL, MANAGED_BY_LABEL, MANAGED_BY_VALUE, Tier, validate_inventory_name,
    },
};

/// Namespace holding inventory records unless overridden.
pub const DEFAULT_INVENTORY_NAMESPACE: &str = "kube-system";
/// Namespaces that are never deleted, whatever a record says.
pub const SYSTEM_NAMESPACES: &[&str] =
    &["default", "kube-system", "kube-public", "kube-node-lease"];
const RECORD_PREFIX: &str = "kiti-inventory-";
const RECORD_KEY: &str = "objects";

/// Names an apply set and where its record lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inventory {
    name: String,
    namespace: String,
}

impl Inventory {
    /// An inventory named `name` (a DNS-1123 label) recorded in `kube-system`.
    pub fn new(name: &str) -> Result<Self, KubeError> {
        validate_inventory_name(name)?;
        Ok(Self {
            name: name.to_owned(),
            namespace: DEFAULT_INVENTORY_NAMESPACE.to_owned(),
        })
    }

    /// Records the inventory in `namespace` instead (which must exist).
    #[must_use]
    pub fn in_namespace(mut self, namespace: impl Into<String>) -> Self {
        self.namespace = namespace.into();
        self
    }

    /// Inventory name (the `kiti.dev/inventory` label value).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Namespace of the record.
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// Name of the record `ConfigMap`.
    pub fn record_name(&self) -> String {
        format!("{RECORD_PREFIX}{}", self.name)
    }
}

/// Deletion propagation for dependents (pods of a Deployment, …).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Propagation {
    /// Dependents are deleted first; the object disappears last.
    #[default]
    Foreground,
    /// The object is deleted at once; the garbage collector removes dependents later.
    Background,
}

/// Options for deleting objects and sets.
#[derive(Debug, Clone)]
pub struct DeleteOptions {
    /// Propagation policy (default foreground). Custom resources are
    /// always deleted in the background (their operators clean up).
    pub propagation: Propagation,
    /// How long to wait for each tier of objects to disappear.
    pub wait: WaitOptions,
    /// Report what would be deleted without deleting.
    pub dry_run: bool,
}

impl Default for DeleteOptions {
    fn default() -> Self {
        Self {
            propagation: Propagation::Foreground,
            wait: WaitOptions::with_timeout(Duration::from_mins(5)),
            dry_run: false,
        }
    }
}

/// What deleting one object did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteAction {
    /// Deleted and gone.
    Deleted,
    /// Already absent (or its kind no longer exists).
    NotFound,
    /// Dry run: would be deleted.
    WouldDelete,
    /// Left in place; the string says why (e.g. now owned by another inventory).
    Kept(String),
}

/// Result of deleting one object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteResult {
    /// The object.
    pub object: ObjectRef,
    /// What happened.
    pub action: DeleteAction,
}

/// Options for [`KubeClient::apply_set`].
#[derive(Debug, Clone, Default)]
pub struct ApplySetOptions {
    /// How each object is applied.
    pub apply: ApplyOptions,
    /// Delete members of the previous set that are not in this one.
    pub prune: bool,
    /// How pruned objects are deleted.
    pub delete: DeleteOptions,
}

/// Outcome of [`KubeClient::apply_set`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplySetReport {
    /// One entry per applied object, in apply order.
    pub applied: Vec<ApplyResult>,
    /// One entry per pruned object, in deletion order.
    pub pruned: Vec<DeleteResult>,
}

/// Identity of an object across API versions (a version bump is not a different object).
fn identity(r: &ObjectRef) -> (&str, &str, Option<&str>, &str) {
    (&r.group, &r.kind, r.namespace.as_deref(), &r.name)
}

/// Members of `previous` that are absent from `current`.
pub(crate) fn prune_candidates(previous: &[ObjectRef], current: &[ObjectRef]) -> Vec<ObjectRef> {
    let keep: std::collections::BTreeSet<_> = current.iter().map(identity).collect();
    previous
        .iter()
        .filter(|r| !keep.contains(&identity(r)))
        .cloned()
        .collect()
}

/// Sorted, de-duplicated union (later entries win on version changes).
fn union(a: &[ObjectRef], b: &[ObjectRef]) -> Vec<ObjectRef> {
    let mut map = BTreeMap::new();
    for r in a.iter().chain(b) {
        map.insert(
            (
                r.group.clone(),
                r.kind.clone(),
                r.namespace.clone(),
                r.name.clone(),
            ),
            r.clone(),
        );
    }
    map.into_values().collect()
}

/// Groups refs into deletion order: reverse of apply order (webhook
/// configurations first, Namespaces last).
pub(crate) fn deletion_tiers(refs: Vec<ObjectRef>) -> Vec<Vec<ObjectRef>> {
    let mut tiers: BTreeMap<std::cmp::Reverse<Tier>, Vec<ObjectRef>> = BTreeMap::new();
    for r in refs {
        let tier = Tier::of(&r, r.namespace.is_some());
        tiers.entry(std::cmp::Reverse(tier)).or_default().push(r);
    }
    tiers.into_values().collect()
}

/// Custom resources are deleted in the background whatever `default`:
/// their operators clean up (finalizers) while the workloads the resource
/// owns still run. In the foreground those would go first (a `CephCluster`
/// would lose its mons before Rook could delete its pools).
fn propagation_for(r: &ObjectRef, default: Propagation) -> Propagation {
    if Tier::of(r, r.namespace.is_some()) == Tier::Custom {
        Propagation::Background
    } else {
        default
    }
}

/// `(apiVersion, kind)` of a CRD's stored version.
fn crd_storage_kind(crd: &serde_json::Value) -> Option<(String, String)> {
    let spec = &crd["spec"];
    let group = spec["group"].as_str()?;
    let kind = spec["names"]["kind"].as_str()?;
    let version = spec["versions"]
        .as_array()?
        .iter()
        .find(|v| v["storage"].as_bool() == Some(true))?["name"]
        .as_str()?;
    Some((format!("{group}/{version}"), kind.to_owned()))
}

fn encode_record(refs: &[ObjectRef]) -> String {
    serde_json::to_string_pretty(refs).expect("object refs always serialize")
}

fn decode_record(inv: &Inventory, cm: &ConfigMap) -> Result<Vec<ObjectRef>, KubeError> {
    let corrupt = |reason: String| KubeError::InventoryCorrupt {
        namespace: inv.namespace.clone(),
        name: inv.record_name(),
        reason,
    };
    let text = cm
        .data
        .as_ref()
        .and_then(|d| d.get(RECORD_KEY))
        .ok_or_else(|| corrupt(format!("missing data key `{RECORD_KEY}`")))?;
    serde_json::from_str(text).map_err(|e| corrupt(e.to_string()))
}

impl KubeClient {
    fn record_api(&self, inv: &Inventory) -> Api<ConfigMap> {
        Api::namespaced(self.client().clone(), &inv.namespace)
    }

    /// Members recorded for `inv`; `None` when there is no record.
    pub async fn inventory_objects(
        &self,
        inv: &Inventory,
    ) -> Result<Option<Vec<ObjectRef>>, KubeError> {
        let target = format!("ConfigMap {}/{}", inv.namespace, inv.record_name());
        let cm = self
            .record_api(inv)
            .get_opt(&inv.record_name())
            .await
            .map_err(|e| KubeError::api("get", &target, e))?;
        cm.map(|cm| decode_record(inv, &cm)).transpose()
    }

    async fn write_record(&self, inv: &Inventory, refs: &[ObjectRef]) -> Result<(), KubeError> {
        let cm = ConfigMap {
            metadata: ObjectMeta {
                name: Some(inv.record_name()),
                namespace: Some(inv.namespace.clone()),
                labels: Some(BTreeMap::from([
                    (MANAGED_BY_LABEL.to_owned(), MANAGED_BY_VALUE.to_owned()),
                    (INVENTORY_LABEL.to_owned(), inv.name.clone()),
                ])),
                ..ObjectMeta::default()
            },
            data: Some(BTreeMap::from([(
                RECORD_KEY.to_owned(),
                encode_record(refs),
            )])),
            ..ConfigMap::default()
        };
        let params = PatchParams::apply(crate::FIELD_MANAGER).force();
        self.record_api(inv)
            .patch(&inv.record_name(), &params, &Patch::Apply(&cm))
            .await
            .map_err(|e| {
                KubeError::api(
                    "apply",
                    format!("ConfigMap {}/{}", inv.namespace, inv.record_name()),
                    e,
                )
            })?;
        Ok(())
    }

    /// Applies `objects` as the set `inv` and, with `prune`, deletes members
    /// of the previous set that are no longer present.
    ///
    /// The record is updated to the union of old and new members *before*
    /// pruning (also when applying fails half-way), so an interrupted run never
    /// forgets an object; after a successful prune it holds exactly the new set.
    /// An object is pruned only if it still carries this set's inventory
    /// label: objects taken over by another set are kept. Dry runs write
    /// nothing and report prune candidates as [`DeleteAction::WouldDelete`].
    pub async fn apply_set(
        &self,
        inv: &Inventory,
        objects: Vec<DynamicObject>,
        opts: &ApplySetOptions,
    ) -> Result<ApplySetReport, KubeError> {
        let previous = self.inventory_objects(inv).await?.unwrap_or_default();
        let mut report = ApplySetReport::default();
        let outcome = self
            .apply_into(objects, Some(&inv.name), &opts.apply, &mut report.applied)
            .await;
        let current: Vec<ObjectRef> = report.applied.iter().map(|a| a.object.clone()).collect();
        if !opts.apply.dry_run {
            self.write_record(inv, &union(&previous, &current)).await?;
        }
        outcome?;

        if opts.prune {
            let stale = prune_candidates(&previous, &current);
            let delete = DeleteOptions {
                dry_run: opts.apply.dry_run || opts.delete.dry_run,
                ..opts.delete.clone()
            };
            report.pruned = self.delete_objects(stale, Some(&inv.name), &delete).await?;
            if !delete.dry_run {
                // Kept objects (adopted by another set) leave this record too.
                self.write_record(inv, &current).await?;
            }
        }
        Ok(report)
    }

    /// Deletes every member of the set `inv` (reverse apply order, waiting for
    /// each tier to disappear), then its record. No record: nothing to do.
    pub async fn delete_set(
        &self,
        inv: &Inventory,
        opts: &DeleteOptions,
    ) -> Result<Vec<DeleteResult>, KubeError> {
        let Some(members) = self.inventory_objects(inv).await? else {
            return Ok(Vec::new());
        };
        let results = self.delete_objects(members, Some(&inv.name), opts).await?;
        if !opts.dry_run {
            let target =
                ObjectRef::new("v1", "ConfigMap", Some(&inv.namespace), &inv.record_name());
            Self::not_found_ok(
                self.record_api(inv)
                    .delete(&inv.record_name(), &DeleteParams::default())
                    .await,
                "delete",
                &target,
            )?;
        }
        Ok(results)
    }

    /// Deletes objects in reverse apply order (namespaced kinds, cluster-scoped
    /// kinds, CRDs, Namespaces), waiting for each tier to be gone before the next.
    pub async fn delete(
        &self,
        objects: Vec<ObjectRef>,
        opts: &DeleteOptions,
    ) -> Result<Vec<DeleteResult>, KubeError> {
        self.delete_objects(objects, None, opts).await
    }

    async fn delete_objects(
        &self,
        objects: Vec<ObjectRef>,
        owner: Option<&str>,
        opts: &DeleteOptions,
    ) -> Result<Vec<DeleteResult>, KubeError> {
        let params = |propagation| DeleteParams {
            propagation_policy: Some(match propagation {
                Propagation::Foreground => PropagationPolicy::Foreground,
                Propagation::Background => PropagationPolicy::Background,
            }),
            ..DeleteParams::default()
        };
        // Custom resources of CRDs about to go that are not members (made
        // at runtime, by operators or users) go right after the members'
        // own: the API server would delete them with their CRD anyway, once
        // the operators that clear their finalizers are gone. Owned ones are
        // left to the garbage collector (their owner's finalizer may need
        // them).
        let mut others = if opts.dry_run {
            Vec::new()
        } else {
            self.instances_of_doomed_crds(&objects, owner).await?
        };
        let mut results = Vec::new();
        let mut tiers: Vec<(Vec<ObjectRef>, Option<&str>)> = Vec::new();
        for tier in deletion_tiers(objects) {
            // After the webhook configurations (deleted first) and the
            // members' custom resources, before the rest.
            let below_custom = tier
                .first()
                .is_some_and(|r| Tier::of(r, r.namespace.is_some()) < Tier::Custom);
            if below_custom && !others.is_empty() {
                tiers.push((std::mem::take(&mut others), None));
            }
            tiers.push((tier, owner));
        }
        if !others.is_empty() {
            tiers.push((others, None));
        }
        for (tier, owner) in tiers {
            let mut waiting = Vec::new();
            for r in tier {
                let params = params(propagation_for(&r, opts.propagation));
                let action = self.delete_one(&r, owner, &params, opts.dry_run).await?;
                if action == DeleteAction::Deleted {
                    waiting.push(r.clone());
                }
                results.push(DeleteResult { object: r, action });
            }
            if !waiting.is_empty() {
                self.wait_deleted(&waiting, &opts.wait).await?;
            }
        }
        Ok(results)
    }

    /// Instances of the CRDs among `objects` that will be deleted (they
    /// exist and, with `owner`, carry its label), other than `objects` and
    /// other than those with an owner.
    async fn instances_of_doomed_crds(
        &self,
        objects: &[ObjectRef],
        owner: Option<&str>,
    ) -> Result<Vec<ObjectRef>, KubeError> {
        let mut out = Vec::new();
        for r in objects.iter().filter(|r| r.is_crd()) {
            let Some(crd) = self.get(r).await? else {
                continue;
            };
            let label = crd
                .metadata
                .labels
                .as_ref()
                .and_then(|l| l.get(INVENTORY_LABEL));
            if owner.is_some_and(|o| label.map(String::as_str) != Some(o)) {
                continue;
            }
            let Some((api_version, kind)) = crd_storage_kind(&crd.data) else {
                continue;
            };
            for o in self
                .list(&api_version, &kind, None)
                .await?
                .unwrap_or_default()
            {
                let owned = o
                    .metadata
                    .owner_references
                    .as_ref()
                    .is_some_and(|v| !v.is_empty());
                let Some(name) = o.metadata.name.as_deref().filter(|_| !owned) else {
                    continue;
                };
                let i = ObjectRef::new(&api_version, &kind, o.metadata.namespace.as_deref(), name);
                if !objects.contains(&i) {
                    out.push(i);
                }
            }
        }
        if !out.is_empty() {
            tracing::info!(
                objects = out.len(),
                "deleting custom resources of CRDs to delete"
            );
        }
        Ok(out)
    }

    async fn delete_one(
        &self,
        r: &ObjectRef,
        owner: Option<&str>,
        params: &DeleteParams,
        dry_run: bool,
    ) -> Result<DeleteAction, KubeError> {
        if r.is_namespace() && SYSTEM_NAMESPACES.contains(&r.name.as_str()) {
            return Ok(DeleteAction::Kept("system namespace".into()));
        }
        let Some(kind) = self.resolve_opt(&r.gvk()).await? else {
            return Ok(DeleteAction::NotFound);
        };
        let api = self.api_for(&kind, r.namespace.as_deref());
        let Some(existing) = Self::not_found_ok(api.get_opt(&r.name).await, "get", r)?.flatten()
        else {
            return Ok(DeleteAction::NotFound);
        };
        if let Some(owner) = owner {
            let label = existing
                .metadata
                .labels
                .as_ref()
                .and_then(|l| l.get(INVENTORY_LABEL));
            if label.map(String::as_str) != Some(owner) {
                let reason = match label {
                    Some(other) => format!("now belongs to inventory `{other}`"),
                    None => format!("no longer labelled {INVENTORY_LABEL}={owner}"),
                };
                tracing::info!(object = %r, %reason, "not pruning");
                return Ok(DeleteAction::Kept(reason));
            }
        }
        if dry_run {
            return Ok(DeleteAction::WouldDelete);
        }
        match Self::not_found_ok(api.delete(&r.name, params).await, "delete", r)? {
            Some(_) => {
                tracing::debug!(object = %r, "deleted");
                Ok(DeleteAction::Deleted)
            }
            None => Ok(DeleteAction::NotFound),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(av: &str, kind: &str, ns: Option<&str>, name: &str) -> ObjectRef {
        ObjectRef::new(av, kind, ns, name)
    }

    #[test]
    fn inventory_names_and_record() {
        let inv = Inventory::new("core").unwrap();
        assert_eq!(inv.record_name(), "kiti-inventory-core");
        assert_eq!(inv.namespace(), "kube-system");
        assert_eq!(inv.clone().in_namespace("kiti").namespace(), "kiti");
        assert!(Inventory::new("Bad_Name").is_err());
    }

    #[test]
    fn prune_ignores_version_changes() {
        let prev = vec![
            r("example.com/v1beta1", "Widget", Some("a"), "w"),
            r("v1", "ConfigMap", Some("a"), "old"),
            r("v1", "ConfigMap", Some("b"), "same-name-other-ns"),
        ];
        let cur = vec![
            r("example.com/v1", "Widget", Some("a"), "w"),
            r("v1", "ConfigMap", Some("a"), "same-name-other-ns"),
        ];
        let stale = prune_candidates(&prev, &cur);
        let names: Vec<_> = stale.iter().map(ToString::to_string).collect();
        assert_eq!(
            names,
            ["v1 ConfigMap a/old", "v1 ConfigMap b/same-name-other-ns"]
        );
    }

    #[test]
    fn union_dedups_and_prefers_new_version() {
        let u = union(
            &[r("example.com/v1beta1", "Widget", Some("a"), "w")],
            &[
                r("example.com/v1", "Widget", Some("a"), "w"),
                r("v1", "Namespace", None, "a"),
            ],
        );
        assert_eq!(u.len(), 2);
        assert!(u.iter().any(|x| x.version == "v1" && x.kind == "Widget"));
    }

    #[test]
    fn stored_kind_of_a_crd() {
        let crd = serde_json::json!({"spec": {
            "group": "csi.ceph.io", "names": {"kind": "ClientProfile"},
            "versions": [{"name": "v1beta1", "storage": false}, {"name": "v1", "storage": true}],
        }});
        assert_eq!(
            crd_storage_kind(&crd),
            Some(("csi.ceph.io/v1".into(), "ClientProfile".into()))
        );
        assert_eq!(crd_storage_kind(&serde_json::json!({"spec": {}})), None);
    }

    #[test]
    fn custom_resources_are_deleted_in_the_background() {
        let fg = Propagation::Foreground;
        let cluster = r("ceph.rook.io/v1", "CephCluster", Some("rook-ceph"), "c");
        assert_eq!(propagation_for(&cluster, fg), Propagation::Background);
        let web = r("apps/v1", "Deployment", Some("demo"), "web");
        assert_eq!(propagation_for(&web, fg), fg);
        let ns = r("v1", "Namespace", None, "demo");
        assert_eq!(propagation_for(&ns, fg), fg);
    }

    #[test]
    fn deletion_order_is_reverse_apply_order() {
        let tiers = deletion_tiers(vec![
            r("v1", "Namespace", None, "demo"),
            r(
                "apiextensions.k8s.io/v1",
                "CustomResourceDefinition",
                None,
                "widgets.example.com",
            ),
            r("example.com/v1", "Widget", Some("demo"), "w"),
            r("rbac.authorization.k8s.io/v1", "ClusterRole", None, "cr"),
            r("apps/v1", "Deployment", Some("demo"), "web"),
        ]);
        let kinds: Vec<Vec<&str>> = tiers
            .iter()
            .map(|t| t.iter().map(|x| x.kind.as_str()).collect())
            .collect();
        assert_eq!(
            kinds,
            [
                vec!["Widget"],
                vec!["Deployment"],
                vec!["ClusterRole"],
                vec!["CustomResourceDefinition"],
                vec!["Namespace"],
            ]
        );
    }

    #[test]
    fn record_round_trip() {
        let inv = Inventory::new("core").unwrap();
        let refs = vec![
            r("v1", "Namespace", None, "demo"),
            r("apps/v1", "Deployment", Some("demo"), "web"),
        ];
        let cm = ConfigMap {
            data: Some(BTreeMap::from([(
                RECORD_KEY.to_owned(),
                encode_record(&refs),
            )])),
            ..ConfigMap::default()
        };
        assert_eq!(decode_record(&inv, &cm).unwrap(), refs);
        let bad = ConfigMap::default();
        assert!(matches!(
            decode_record(&inv, &bad),
            Err(KubeError::InventoryCorrupt { .. })
        ));
    }
}

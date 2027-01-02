// SPDX-License-Identifier: Apache-2.0
//! Apply sets: labelled objects plus an inventory record, with prune.
//!
//! Every object of a set carries `app.kubernetes.io/managed-by: kiti` and
//! `kiti.dev/inventory: <name>`. The set's members are recorded in a
//! `ConfigMap` `kiti-inventory-<name>` (key `objects`, a JSON list of
//! [`ObjectRef`]s) before they are applied. The record of a set whose first
//! installation has not finished is annotated `kiti.dev/incomplete`. A
//! `ConfigMap` rather than a `Secret`: the record holds only object
//! references, nothing sensitive, so it stays readable with ordinary RBAC and
//! plain `kubectl get` while debugging, and no Secret read access is needed
//! just to prune.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use k8s_openapi::api::core::v1::ConfigMap;
use kube::{
    Api,
    api::{
        DeleteParams, DynamicObject, ListParams, ObjectMeta, Patch, PatchParams, PropagationPolicy,
    },
    discovery::verbs,
};

use crate::{
    ApplyAction, ApplyOptions, ApplyResult, KubeClient, KubeError, ObjectRef, ResolvedKind,
    WaitOptions,
    error::is_not_found,
    manifest::{
        INVENTORY_LABEL, MANAGED_BY_LABEL, MANAGED_BY_VALUE, Tier, validate_inventory_name,
    },
    status::{Readiness, condition_is},
};

/// Namespace holding inventory records unless overridden.
pub const DEFAULT_INVENTORY_NAMESPACE: &str = "kube-system";
/// Namespaces that are never deleted, whatever a record says.
pub const SYSTEM_NAMESPACES: &[&str] =
    &["default", "kube-system", "kube-public", "kube-node-lease"];
const RECORD_PREFIX: &str = "kiti-inventory-";
const RECORD_KEY: &str = "objects";
/// Annotation of a record whose set was never installed completely.
const INCOMPLETE_ANNOTATION: &str = "kiti.dev/incomplete";
/// Annotations of a record: its [`Revision`].
const REVISION_ANNOTATION: &str = "kiti.dev/revision";
const REVISION_INPUT_ANNOTATION: &str = "kiti.dev/revision-input";
/// Annotation with which a chart asks to leave an object in place.
pub const RESOURCE_POLICY: &str = "helm.sh/resource-policy";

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
    /// Dry run only: what earlier steps of the real run would have changed
    /// by then.
    pub expected: Expected,
}

/// Changes a real run would have made to objects before a deletion, which
/// a dry run has to assume: objects another set has taken over, or deleted
/// already.
#[derive(Debug, Clone, Default)]
pub struct Expected(BTreeMap<Identity, Option<String>>);

type Identity = (String, String, Option<String>, String);

fn owned_identity(r: &ObjectRef) -> Identity {
    let (group, kind, ns, name) = identity(r);
    (
        group.to_owned(),
        kind.to_owned(),
        ns.map(str::to_owned),
        name.to_owned(),
    )
}

impl Expected {
    /// `r` will have been applied as a member of the set `inventory`.
    pub fn applied(&mut self, r: &ObjectRef, inventory: &str) {
        self.0.insert(owned_identity(r), Some(inventory.to_owned()));
    }

    /// `r` will have been deleted.
    pub fn deleted(&mut self, r: &ObjectRef) {
        self.0.insert(owned_identity(r), None);
    }

    /// The CRDs the set `inventory` will have taken over.
    fn crds_of<'a>(&'a self, inventory: &'a str) -> impl Iterator<Item = ObjectRef> + 'a {
        self.0
            .iter()
            .filter(move |(_, owner)| owner.as_deref() == Some(inventory))
            .map(|((group, kind, _, name), _)| {
                ObjectRef::new(&format!("{group}/v1"), kind, None, name)
            })
            .filter(ObjectRef::is_crd)
    }

    fn is_deleted(&self, r: &ObjectRef) -> bool {
        matches!(self.0.get(&owned_identity(r)), Some(None))
    }
}

impl Default for DeleteOptions {
    fn default() -> Self {
        Self {
            propagation: Propagation::Foreground,
            wait: WaitOptions::with_timeout(Duration::from_mins(5)),
            dry_run: false,
            expected: Expected::default(),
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
    /// Left in place; the string says why (e.g. now owned by another
    /// inventory, or annotated `helm.sh/resource-policy: keep`).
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

/// Which version of itself a set is at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revision {
    /// Counts from 1.
    pub number: i64,
    /// Tells whether the next version differs, in a form of the caller's.
    /// Everybody who can read the record sees it.
    pub input: String,
}

/// What is recorded about a set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InventoryRecord {
    /// The members, with those planned but not (yet) applied.
    pub objects: Vec<ObjectRef>,
    /// The first installation has not finished. Upgrades leave this `false`.
    pub incomplete: bool,
    /// The last one [`ApplySetOptions::revision`] gave.
    pub revision: Option<Revision>,
}

/// Options for [`KubeClient::apply_set`].
#[derive(Debug, Clone, Default)]
pub struct ApplySetOptions {
    /// How each object is applied.
    pub apply: ApplyOptions,
    /// Delete members of the previous set that are not in this one.
    pub prune: bool,
    /// Applying the objects does not finish the first installation of the
    /// set: its record stays incomplete until
    /// [`complete_set`](KubeClient::complete_set).
    pub more_to_come: bool,
    /// Recorded before anything is applied; `None` leaves what is recorded.
    pub revision: Option<Revision>,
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

/// `(group, kind)` of the refs without a namespace: cluster-scoped kinds.
fn cluster_scoped<'a>(
    refs: impl IntoIterator<Item = &'a ObjectRef>,
) -> BTreeSet<(&'a str, &'a str)> {
    refs.into_iter()
        .filter(|r| r.namespace.is_none())
        .map(|r| (r.group.as_str(), r.kind.as_str()))
        .collect()
}

/// `r`, without a namespace if its kind is in `cluster`: a member recorded
/// before its kind was served has the default one, on a guess
/// ([`KubeClient::planned_refs`]).
fn settled(r: &ObjectRef, cluster: &BTreeSet<(&str, &str)>) -> ObjectRef {
    let mut r = r.clone();
    if cluster.contains(&(r.group.as_str(), r.kind.as_str())) {
        r.namespace = None;
    }
    r
}

/// Sorted, de-duplicated union (later entries win on version changes).
/// `fresh`, one of the two, tells which kinds are cluster-scoped now.
fn union(a: &[ObjectRef], b: &[ObjectRef], fresh: &[ObjectRef]) -> Vec<ObjectRef> {
    let cluster = cluster_scoped(fresh);
    let mut map = BTreeMap::new();
    for r in a.iter().chain(b).map(|r| settled(r, &cluster)) {
        map.insert(
            (
                r.group.clone(),
                r.kind.clone(),
                r.namespace.clone(),
                r.name.clone(),
            ),
            r,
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

/// What to do besides deleting the objects asked for.
#[derive(Debug, Default)]
struct DeletionPlan {
    /// CRDs and Namespaces to leave because of what they hold, and why.
    kept: BTreeMap<ObjectRef, String>,
    /// Custom resources that are no members, to delete early.
    others: Vec<ObjectRef>,
    /// Names of the `APIService`s (`v1.example.com`) among the members.
    own_apis: BTreeSet<String>,
    /// By `group/kind`, the `apiVersion` to read custom resources of the
    /// member CRDs in.
    own_versions: BTreeMap<String, String>,
}

/// `group/kind`, whatever the version.
fn kind_of(api_version: &str, kind: &str) -> String {
    let group = api_version.split_once('/').map_or("", |(group, _)| group);
    format!("{group}/{kind}")
}

/// Objects per page of a list when looking for objects to keep.
const CHECK_PAGE: u32 = 100;
/// Longest wait for one page when looking for objects to keep. The client
/// retries an unavailable API for minutes.
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

fn check_limit(opts: &DeleteOptions) -> Duration {
    CHECK_TIMEOUT.min(opts.wait.timeout)
}

/// `work`, a check for objects to keep, until `opts` cancels it.
async fn cancellable<T>(
    opts: &DeleteOptions,
    work: impl Future<Output = Result<T, KubeError>>,
) -> Result<T, KubeError> {
    let cancel = opts.wait.cancel.clone().unwrap_or_default();
    tokio::select! {
        () = cancel.cancelled() => Err(KubeError::Cancelled {
            what: "the check for objects to keep".to_owned(),
        }),
        r = work => r,
    }
}

fn first_kept(instances: &[(ObjectRef, ObjectMeta)]) -> Option<&ObjectRef> {
    instances.iter().find(|(_, m)| is_keep(m)).map(|(i, _)| i)
}

fn holds(held: &ObjectRef) -> String {
    format!("holds {held} ({RESOURCE_POLICY}: keep)")
}

/// `(apiVersion, kind)` of a CRD's served versions, the stored one first.
fn crd_served_kinds(crd: &serde_json::Value) -> Vec<(String, String)> {
    let spec = &crd["spec"];
    let (Some(group), Some(kind), Some(versions)) = (
        spec["group"].as_str(),
        spec["names"]["kind"].as_str(),
        spec["versions"].as_array(),
    ) else {
        return Vec::new();
    };
    let mut served: Vec<_> = versions
        .iter()
        .filter(|v| v["served"].as_bool() == Some(true))
        .collect();
    served.sort_by_key(|v| v["storage"].as_bool() != Some(true));
    served
        .into_iter()
        .filter_map(|v| Some((format!("{group}/{}", v["name"].as_str()?), kind.to_owned())))
        .collect()
}

/// The inventory an object belongs to.
fn inventory_label(meta: &ObjectMeta) -> Option<&str> {
    meta.labels
        .as_ref()?
        .get(INVENTORY_LABEL)
        .map(String::as_str)
}

/// The inventory `r` belongs to when `opts` gets to it.
fn owner_of<'a>(r: &ObjectRef, meta: &'a ObjectMeta, opts: &'a DeleteOptions) -> Option<&'a str> {
    let expected = opts.expected.0.get(&owned_identity(r));
    match expected.filter(|_| opts.dry_run) {
        Some(owner) => owner.as_deref(),
        None => inventory_label(meta),
    }
}

/// Whether `meta` carries `helm.sh/resource-policy: keep` (any case, as Helm
/// reads it).
fn is_keep(meta: &ObjectMeta) -> bool {
    meta.annotations
        .as_ref()
        .and_then(|a| a.get(RESOURCE_POLICY))
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("keep"))
}

fn encode_record(refs: &[ObjectRef]) -> String {
    serde_json::to_string_pretty(refs).expect("object refs always serialize")
}

fn decode_record(inv: &Inventory, cm: &ConfigMap) -> Result<InventoryRecord, KubeError> {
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
    let annotation = |key| cm.metadata.annotations.as_ref().and_then(|a| a.get(key));
    let number = annotation(REVISION_ANNOTATION).and_then(|n| n.parse().ok());
    Ok(InventoryRecord {
        objects: serde_json::from_str(text).map_err(|e| corrupt(e.to_string()))?,
        // Records of kiti 0.1.0 have no mark: they count as complete.
        incomplete: annotation(INCOMPLETE_ANNOTATION).is_some(),
        revision: number
            .zip(annotation(REVISION_INPUT_ANNOTATION))
            .map(|(number, input)| Revision {
                number,
                input: input.clone(),
            }),
    })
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
        Ok(self.inventory_record(inv).await?.map(|r| r.objects))
    }

    /// The record of `inv`, if there is one.
    pub async fn inventory_record(
        &self,
        inv: &Inventory,
    ) -> Result<Option<InventoryRecord>, KubeError> {
        let target = format!("ConfigMap {}/{}", inv.namespace, inv.record_name());
        let cm = self
            .record_api(inv)
            .get_opt(&inv.record_name())
            .await
            .map_err(|e| KubeError::api("get", &target, e))?;
        cm.map(|cm| decode_record(inv, &cm)).transpose()
    }

    /// Names of the sets recorded in [`DEFAULT_INVENTORY_NAMESPACE`].
    pub async fn inventory_names(&self) -> Result<Vec<String>, KubeError> {
        let records: Api<ConfigMap> =
            Api::namespaced(self.client().clone(), DEFAULT_INVENTORY_NAMESPACE);
        let labels = format!("{MANAGED_BY_LABEL}={MANAGED_BY_VALUE},{INVENTORY_LABEL}");
        let list = records
            .list(&ListParams::default().labels(&labels))
            .await
            .map_err(|e| KubeError::api("list", "ConfigMaps kube-system", e))?;
        Ok(list
            .items
            .into_iter()
            .filter_map(|cm| {
                // Members are labelled too: only a set's record counts.
                let name = cm.metadata.labels?.remove(INVENTORY_LABEL)?;
                let record = format!("{RECORD_PREFIX}{name}");
                (cm.metadata.name? == record).then_some(name)
            })
            .collect())
    }

    async fn write_record(
        &self,
        inv: &Inventory,
        record: &InventoryRecord,
    ) -> Result<(), KubeError> {
        // What is left out, server-side apply removes.
        let mut annotations = BTreeMap::new();
        if record.incomplete {
            annotations.insert(INCOMPLETE_ANNOTATION.to_owned(), "true".to_owned());
        }
        if let Some(r) = &record.revision {
            annotations.insert(REVISION_ANNOTATION.to_owned(), r.number.to_string());
            annotations.insert(REVISION_INPUT_ANNOTATION.to_owned(), r.input.clone());
        }
        let cm = ConfigMap {
            metadata: ObjectMeta {
                name: Some(inv.record_name()),
                namespace: Some(inv.namespace.clone()),
                labels: Some(BTreeMap::from([
                    (MANAGED_BY_LABEL.to_owned(), MANAGED_BY_VALUE.to_owned()),
                    (INVENTORY_LABEL.to_owned(), inv.name.clone()),
                ])),
                annotations: (!annotations.is_empty()).then_some(annotations),
                ..ObjectMeta::default()
            },
            data: Some(BTreeMap::from([(
                RECORD_KEY.to_owned(),
                encode_record(&record.objects),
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

    /// Adds `planned` to the record of `inv`, before they are applied: an
    /// interrupted run then never forgets an object. Without a record, starts
    /// an incomplete one. Returns the record as it is now.
    ///
    /// Members that are never created, or turn out to belong to somebody
    /// else, do no harm: only objects labelled as the set's are deleted.
    pub async fn record_planned(
        &self,
        inv: &Inventory,
        planned: &[ObjectRef],
    ) -> Result<InventoryRecord, KubeError> {
        let previous = self.inventory_record(inv).await?;
        self.extend_record(inv, previous, planned, None).await
    }

    async fn extend_record(
        &self,
        inv: &Inventory,
        previous: Option<InventoryRecord>,
        planned: &[ObjectRef],
        revision: Option<&Revision>,
    ) -> Result<InventoryRecord, KubeError> {
        let recorded = previous.as_ref().and_then(|r| r.revision.as_ref());
        let old = previous.as_ref().map_or(&[][..], |r| &r.objects);
        let next = InventoryRecord {
            // Until it is applied, a member is served in the version it has.
            objects: union(planned, old, planned),
            incomplete: previous.as_ref().is_none_or(|r| r.incomplete),
            revision: revision.or(recorded).cloned(),
        };
        let known = previous.is_some()
            && prune_candidates(planned, old).is_empty()
            && next.revision.as_ref() == recorded;
        if !known {
            self.write_record(inv, &next).await?;
        }
        Ok(next)
    }

    /// Marks the set `inv` as completely installed, after an
    /// [`apply_set`](Self::apply_set) with
    /// [`more_to_come`](ApplySetOptions::more_to_come).
    pub async fn complete_set(&self, inv: &Inventory) -> Result<(), KubeError> {
        match self.inventory_record(inv).await? {
            Some(mut r) if r.incomplete => {
                r.incomplete = false;
                self.write_record(inv, &r).await
            }
            _ => Ok(()),
        }
    }

    /// Applies `objects` as the set `inv` and, with `prune`, deletes members
    /// of the previous set that are no longer present.
    ///
    /// The union of old and new members is recorded *before* anything is
    /// applied, so an interrupted run never forgets an object; after a
    /// successful prune the record holds exactly the new set.
    /// An object is pruned only if it still carries this set's inventory
    /// label: objects taken over by another set are kept, and so are those
    /// annotated `helm.sh/resource-policy: keep` (see
    /// [`delete_set`](Self::delete_set)). Dry runs write
    /// nothing and report prune candidates as [`DeleteAction::WouldDelete`].
    pub async fn apply_set(
        &self,
        inv: &Inventory,
        objects: Vec<DynamicObject>,
        opts: &ApplySetOptions,
    ) -> Result<ApplySetReport, KubeError> {
        let recorded = self.inventory_record(inv).await?;
        let previous = recorded
            .as_ref()
            .map(|r| r.objects.clone())
            .unwrap_or_default();
        let mut record = InventoryRecord::default();
        if !opts.apply.dry_run {
            let planned = self.planned_refs(&objects, &opts.apply).await?;
            record = self
                .extend_record(inv, recorded, &planned, opts.revision.as_ref())
                .await?;
        }
        let mut report = ApplySetReport::default();
        let outcome = self
            .apply_into(objects, Some(&inv.name), &opts.apply, &mut report.applied)
            .await;
        let current: Vec<ObjectRef> = report.applied.iter().map(|a| a.object.clone()).collect();
        record.incomplete &= opts.more_to_come || outcome.is_err();
        if !opts.apply.dry_run {
            record.objects = union(&record.objects, &current, &current);
            let written = self.write_record(inv, &record).await;
            if let (Err(_), Err(error)) = (&outcome, &written) {
                // The members are recorded already, some perhaps in an older version.
                tracing::warn!(inventory = %inv.name, %error, "cannot update the record");
            } else {
                written?;
            }
        }
        outcome?;

        if opts.prune {
            // What a dry run skipped may lack a namespace for other reasons.
            let checked = report
                .applied
                .iter()
                .filter(|a| !matches!(a.action, ApplyAction::DryRunSkipped(_)));
            let cluster = cluster_scoped(checked.map(|a| &a.object));
            let previous: Vec<_> = previous.iter().map(|r| settled(r, &cluster)).collect();
            let mut stale = prune_candidates(&previous, &current);
            // A dry run does not know the scope of a kind not served yet, so
            // the namespace of such an object may be missing.
            stale.retain(|s| {
                !report.applied.iter().any(|a| {
                    let skipped = matches!(a.action, ApplyAction::DryRunSkipped(_));
                    let o = &a.object;
                    skipped
                        && o.namespace.is_none()
                        && (s.namespace.is_none() || s.namespace == opts.apply.default_namespace)
                        && (&o.group, &o.kind, &o.name) == (&s.group, &s.kind, &s.name)
                })
            });
            let mut delete = DeleteOptions {
                dry_run: opts.apply.dry_run || opts.delete.dry_run,
                ..opts.delete.clone()
            };
            if delete.dry_run {
                // By now a real run would have made these the set's.
                for a in &report.applied {
                    delete.expected.applied(&a.object, &inv.name);
                }
            }
            report.pruned = self.delete_objects(stale, Some(&inv.name), &delete).await?;
            if !delete.dry_run {
                // Kept objects (adopted by another set, or by their resource
                // policy) leave this record too.
                record.objects = current;
                self.write_record(inv, &record).await?;
            }
        }
        Ok(report)
    }

    /// Deletes every member of the set `inv` (reverse apply order, waiting for
    /// each tier to disappear), then its record. No record: nothing to do.
    ///
    /// Objects whose live state is annotated `helm.sh/resource-policy: keep`
    /// stay, with the CRD they are instances of and the Namespace they are in.
    /// They keep their labels: the next set that applies them adopts them.
    /// Needs permission to list every kind in the set's Namespaces; when they
    /// cannot be checked, or the instances of a CRD cannot be read, nothing is
    /// deleted.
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
    /// Explicit: neither ownership nor `helm.sh/resource-policy` is considered.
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
        // Custom resources that are not members (made at runtime, by
        // operators or users) but would go with their CRD or, for a CRD to
        // keep, with their Namespace go right after the members' own: the
        // API server would delete them anyway, once the operators that clear
        // their finalizers are gone. Owned ones are left to the garbage
        // collector (their owner's finalizer may need them).
        let mut plan =
            cancellable(opts, Box::pin(self.plan_deletion(&objects, owner, opts))).await?;
        let mut others = std::mem::take(&mut plan.others);
        let plan = owner.is_some().then_some(&plan);
        if !others.is_empty() && !opts.dry_run {
            tracing::info!(
                objects = others.len(),
                "deleting custom resources of CRDs or namespaces to delete"
            );
        }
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
                let action = Box::pin(self.delete_one(&r, owner, plan, opts)).await?;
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

    /// Looks at what deleting `objects` would take along, before any of it
    /// is deleted: a failure here leaves the set whole.
    async fn plan_deletion(
        &self,
        objects: &[ObjectRef],
        owner: Option<&str>,
        opts: &DeleteOptions,
    ) -> Result<DeletionPlan, KubeError> {
        let limit = check_limit(opts);
        let mut plan = DeletionPlan {
            own_apis: objects
                .iter()
                .filter(|r| r.group == "apiregistration.k8s.io" && r.kind == "APIService")
                .map(|r| r.name.clone())
                .collect(),
            ..DeletionPlan::default()
        };

        // `(CRD, whether it stays)`.
        let mut crds = Vec::new();
        for r in objects.iter().filter(|r| r.is_crd()) {
            if let Some(crd) = self.get(r).await?
                && owner.is_none_or(|o| owner_of(r, &crd.metadata, opts) == Some(o))
            {
                // Another version may need a converter that is part of the
                // set and gone already. A refused CRD serves nothing.
                if condition_is(&crd.data, "Established", "True") == Readiness::Ready
                    && let Some((version, kind)) = crd_served_kinds(&crd.data).into_iter().next()
                {
                    plan.own_versions.insert(kind_of(&version, &kind), version);
                }
                let stays = owner.is_some() && is_keep(&crd.metadata);
                crds.push((r.clone(), crd, stays));
            }
        }

        // Namespaces of the set that will go.
        let mut doomed = Vec::new();
        if let Some(owner) = owner {
            for r in objects.iter().filter(|r| r.is_namespace()) {
                if SYSTEM_NAMESPACES.contains(&r.name.as_str()) {
                    continue;
                }
                let Some(ns) = self.get(r).await? else {
                    continue;
                };
                if owner_of(r, &ns.metadata, opts) != Some(owner) || is_keep(&ns.metadata) {
                    continue;
                }
                let held = self.kept_in_namespace(&r.name, &plan, limit);
                match held.await? {
                    Some(held) => {
                        plan.kept.insert(r.clone(), holds(&held));
                    }
                    None => doomed.push(r.name.as_str()),
                }
            }
        }

        if let Some(owner) = owner
            && !doomed.is_empty()
        {
            // CRDs the set kept earlier left its record, not its label.
            let labelled = self.labelled_crds(owner).await.unwrap_or_else(|e| {
                tracing::warn!(error = %e, "cannot look for CRDs kept earlier");
                Vec::new()
            });
            for (r, crd) in labelled {
                if !crds.iter().any(|(m, ..)| m.name == r.name)
                    && owner_of(&r, &crd.metadata, opts) == Some(owner)
                {
                    crds.push((r, crd, true));
                }
            }
            // Not labelled yet in a dry run.
            for r in opts.expected.crds_of(owner).filter(|_| opts.dry_run) {
                if !crds.iter().any(|(m, ..)| m.name == r.name)
                    && let Some(crd) = self.get(&r).await?
                {
                    crds.push((r, crd, true));
                }
            }
        }

        for (r, crd, mut stays) in crds {
            let mut instances = Vec::new();
            if stays {
                // Only the order of deletion depends on these.
                for ns in &doomed {
                    match self.crd_instances(&crd, Some(ns), limit).await {
                        Ok(found) => instances.extend(found),
                        Err(e) => tracing::warn!(error = %e, "not deleting them early"),
                    }
                }
            } else {
                instances = self.crd_instances(&crd, None, limit).await?;
                if let Some(held) = first_kept(&instances).filter(|_| owner.is_some()) {
                    plan.kept.insert(r, holds(held));
                    stays = true;
                }
            }
            let others = instances.iter().filter(|(i, m)| {
                let owned = m.owner_references.as_ref().is_some_and(|v| !v.is_empty());
                let member = objects.iter().any(|o| identity(o) == identity(i));
                let ns = i.namespace.as_deref();
                let gone = opts.dry_run && opts.expected.is_deleted(i);
                !owned && !member && !gone && (!stays || ns.is_some_and(|ns| doomed.contains(&ns)))
            });
            plan.others.extend(others.map(|(i, _)| i.clone()));
        }
        Ok(plan)
    }

    /// CRDs that carry the label of the set `owner`.
    async fn labelled_crds(
        &self,
        owner: &str,
    ) -> Result<Vec<(ObjectRef, DynamicObject)>, KubeError> {
        let r = ObjectRef::new(
            "apiextensions.k8s.io/v1",
            "CustomResourceDefinition",
            None,
            "",
        );
        let kind = self.resolve(&r.gvk()).await?;
        let labels = format!("{INVENTORY_LABEL}={owner}");
        let list = self
            .api_for(&kind, None)
            .list(&ListParams::default().labels(&labels))
            .await
            .map_err(|e| KubeError::api("list", "CustomResourceDefinitions", e))?;
        Ok(list
            .items
            .into_iter()
            .filter_map(|crd| {
                let name = crd.metadata.name.clone()?;
                Some((ObjectRef { name, ..r.clone() }, crd))
            })
            .collect())
    }

    /// The custom resources of `crd`, in `ns` or everywhere, in the stored
    /// version if it is served, else in another. An error when none can be
    /// read: that is not the same as having no instances.
    async fn crd_instances(
        &self,
        crd: &DynamicObject,
        ns: Option<&str>,
        limit: Duration,
    ) -> Result<Vec<(ObjectRef, ObjectMeta)>, KubeError> {
        // Never accepted: it cannot have any, and its kind may be another's.
        if condition_is(&crd.data, "Established", "True") != Readiness::Ready {
            return Ok(Vec::new());
        }
        let error = |reason| KubeError::CrdInstances {
            name: crd.metadata.name.clone().unwrap_or_default(),
            reason,
        };
        for (api_version, kind) in crd_served_kinds(&crd.data) {
            let gvk = ObjectRef::new(&api_version, &kind, None, "").gvk();
            let Some(resolved) = self.resolve_opt(&gvk).await? else {
                continue;
            };
            let found = self.list_metadata(&resolved, ns, limit).await;
            let Some(items) = found.map_err(error)? else {
                continue;
            };
            return Ok(items
                .into_iter()
                .filter_map(|m| {
                    let ns = m.namespace.as_deref();
                    let r = ObjectRef::new(&api_version, &kind, ns, m.name.as_deref()?);
                    Some((r, m))
                })
                .collect());
        }
        Err(error("the server serves none of its versions".to_owned()))
    }

    /// Metadata of the objects of `kind`, in `ns` or everywhere; `None` when
    /// the server does not know the kind. Read in pages, each within
    /// `limit`: many objects over a slow link may take long.
    async fn list_metadata(
        &self,
        kind: &ResolvedKind,
        ns: Option<&str>,
        limit: Duration,
    ) -> Result<Option<Vec<ObjectMeta>>, String> {
        let api = self.api_for(kind, ns);
        let mut params = ListParams::default().limit(CHECK_PAGE);
        let mut out = Vec::new();
        loop {
            let page = match tokio::time::timeout(limit, api.list_metadata(&params)).await {
                Ok(Ok(page)) => page,
                Ok(Err(e)) if is_not_found(&e) => return Ok(None),
                Ok(Err(e)) => return Err(e.to_string()),
                Err(_) => return Err(format!("no answer within {limit:?}")),
            };
            out.extend(page.items.into_iter().map(|o| o.metadata));
            match page.metadata.continue_.filter(|t| !t.is_empty()) {
                Some(token) => params = params.continue_token(&token),
                None => return Ok(Some(out)),
            }
        }
    }

    /// An object of the namespace `ns` to keep, of whatever kind and whoever
    /// made it: a set forgets the objects it kept, so its record cannot tell.
    /// Not looked at: kinds that cannot be deleted, which do not go with the
    /// namespace, and those served by the set's own APIs, whose backend is part of
    /// the set and may be gone already.
    async fn kept_in_namespace(
        &self,
        ns: &str,
        plan: &DeletionPlan,
        limit: Duration,
    ) -> Result<Option<ObjectRef>, KubeError> {
        tracing::info!(namespace = ns, "looking for objects to keep");
        self.refresh_discovery().await?;
        for mut kind in self.served_kinds().await {
            let res = &mut kind.resource;
            if let Some(own) = plan.own_versions.get(&kind_of(&res.api_version, &res.kind)) {
                res.api_version.clone_from(own);
                res.version = own.rsplit('/').next().unwrap_or(own).to_owned();
            }
            let res = &kind.resource;
            let can = |verb| kind.capabilities.supports_operation(verb);
            if !kind.namespaced()
                || !can(verbs::LIST)
                || !can(verbs::DELETE)
                || plan
                    .own_apis
                    .contains(&format!("{}.{}", res.version, res.group))
            {
                continue;
            }
            let found = self.list_metadata(&kind, Some(ns), limit).await;
            let items = found.map_err(|reason| KubeError::NamespaceCheck {
                namespace: ns.to_owned(),
                kind: format!("{} {}", res.api_version, res.kind),
                reason,
            })?;
            let held = items.unwrap_or_default().into_iter().find(is_keep);
            if let Some(name) = held.and_then(|m| m.name) {
                let r = ObjectRef::new(&res.api_version, &res.kind, Some(ns), &name);
                return Ok(Some(r));
            }
        }
        Ok(None)
    }

    /// Deletes `r`, unless `owner` is given and does not own it or, with a
    /// `plan` (a set is being removed), it is to be kept.
    async fn delete_one(
        &self,
        r: &ObjectRef,
        owner: Option<&str>,
        plan: Option<&DeletionPlan>,
        opts: &DeleteOptions,
    ) -> Result<DeleteAction, KubeError> {
        if r.is_namespace() && SYSTEM_NAMESPACES.contains(&r.name.as_str()) {
            return Ok(DeleteAction::Kept("system namespace".into()));
        }
        let Some(kind) = self.resolve_opt(&r.gvk()).await? else {
            return Ok(DeleteAction::NotFound);
        };
        // The recorded namespace may be a guess (see `settled`).
        let mut r = r.clone();
        if !kind.namespaced() {
            r.namespace = None;
        }
        let r = &r;
        if opts.dry_run && opts.expected.is_deleted(r) {
            return Ok(DeleteAction::NotFound);
        }
        let api = self.api_for(&kind, r.namespace.as_deref());
        let Some(existing) = Self::not_found_ok(api.get_opt(&r.name).await, "get", r)?.flatten()
        else {
            return Ok(DeleteAction::NotFound);
        };
        if let Some(owner) = owner {
            let label = owner_of(r, &existing.metadata, opts);
            if label != Some(owner) {
                let reason = match label {
                    Some(other) => format!("now belongs to inventory `{other}`"),
                    None => format!("not labelled {INVENTORY_LABEL}={owner}"),
                };
                tracing::info!(object = %r, %reason, "not pruning");
                return Ok(DeleteAction::Kept(reason));
            }
        }
        if let Some(plan) = plan
            && let Some(reason) = self.keep_reason(r, &existing, plan, opts).await?
        {
            tracing::info!(object = %r, %reason, "keeping");
            return Ok(DeleteAction::Kept(reason));
        }
        if opts.dry_run {
            return Ok(DeleteAction::WouldDelete);
        }
        let params = DeleteParams {
            propagation_policy: Some(match propagation_for(r, opts.propagation) {
                Propagation::Foreground => PropagationPolicy::Foreground,
                Propagation::Background => PropagationPolicy::Background,
            }),
            ..DeleteParams::default()
        };
        match Self::not_found_ok(api.delete(&r.name, &params).await, "delete", r)? {
            Some(_) => {
                tracing::debug!(object = %r, "deleted");
                Ok(DeleteAction::Deleted)
            }
            None => Ok(DeleteAction::NotFound),
        }
    }

    /// Why `r`, about to be deleted, must stay. What it holds is looked up
    /// again: the rest of the set may have taken minutes to go. When that
    /// fails the plan stands, so that the removal does not stop half-way.
    async fn keep_reason(
        &self,
        r: &ObjectRef,
        existing: &DynamicObject,
        plan: &DeletionPlan,
        opts: &DeleteOptions,
    ) -> Result<Option<String>, KubeError> {
        if is_keep(&existing.metadata) {
            return Ok(Some(format!("{RESOURCE_POLICY}: keep")));
        }
        if let Some(reason) = plan.kept.get(r) {
            return Ok(Some(reason.clone()));
        }
        if opts.dry_run {
            return Ok(None);
        }
        let limit = check_limit(opts);
        let again = async {
            if r.is_namespace() {
                self.kept_in_namespace(&r.name, plan, limit).await
            } else if r.is_crd() {
                let instances = self.crd_instances(existing, None, limit).await?;
                Ok(first_kept(&instances).cloned())
            } else {
                Ok(None)
            }
        };
        match cancellable(opts, again).await {
            Ok(held) => Ok(held.as_ref().map(holds)),
            Err(e @ KubeError::Cancelled { .. }) => Err(e),
            Err(e) => {
                tracing::warn!(object = %r, error = %e, "cannot check again for objects to keep");
                Ok(None)
            }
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
            &[],
        );
        assert_eq!(u.len(), 2);
        assert!(u.iter().any(|x| x.version == "v1" && x.kind == "Widget"));
    }

    #[test]
    fn served_kinds_of_a_crd() {
        let crd = |served: [bool; 3]| {
            serde_json::json!({"spec": {
                "group": "csi.ceph.io", "names": {"kind": "ClientProfile"},
                "versions": [
                    {"name": "v1alpha1", "served": served[0], "storage": false},
                    {"name": "v1beta1", "served": served[1], "storage": false},
                    {"name": "v1", "served": served[2], "storage": true},
                ],
            }})
        };
        let of = |served| -> Vec<String> {
            let kinds = crd_served_kinds(&crd(served));
            assert!(kinds.iter().all(|(_, k)| k == "ClientProfile"));
            kinds.into_iter().map(|(v, _)| v).collect()
        };
        assert_eq!(
            of([false, true, true]),
            ["csi.ceph.io/v1", "csi.ceph.io/v1beta1"]
        );
        assert_eq!(of([false, true, false]), ["csi.ceph.io/v1beta1"]);
        assert!(crd_served_kinds(&serde_json::json!({"spec": {}})).is_empty());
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
        let record = decode_record(&inv, &cm).unwrap();
        assert_eq!(record.objects, refs);
        assert!(!record.incomplete);
        let bad = ConfigMap::default();
        assert!(matches!(
            decode_record(&inv, &bad),
            Err(KubeError::InventoryCorrupt { .. })
        ));
    }
}

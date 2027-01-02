// SPDX-License-Identifier: Apache-2.0
//! Applying a rendered service to the cluster and removing it again.

use kiti_kube::{
    ApplyAction, ApplyOptions, ApplySetOptions, ApplySetReport, DeleteAction, DeleteOptions,
    DeleteResult, DynamicObject, Expected, Inventory, InventoryRecord, KubeClient, NamespaceOwner,
    ObjectRef, Planned, Revision, WaitOptions,
};
use serde::Serialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{ResolvedService, ServiceError};

/// Inventory (apply set) name of a service.
pub fn inventory_for(service: &str) -> Result<Inventory, ServiceError> {
    Ok(Inventory::new(&format!("svc-{service}"))?)
}

#[derive(Clone, Debug, Default)]
pub struct DeployOptions {
    /// Server-side dry run: validate against the cluster, change nothing.
    pub dry_run: bool,
    pub cancel: Option<CancellationToken>,
    /// Dry run only: what the steps before would have created.
    pub planned: Planned,
    /// Dry run only: what the steps before would have taken over or deleted.
    pub expected: Expected,
}

/// What a dry run says one set would have done to its objects.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Changes {
    pub create: Vec<ObjectRef>,
    pub configure: Vec<ObjectRef>,
    pub prune: Vec<ObjectRef>,
    /// Objects the server could not check.
    pub unchecked: Vec<Unchecked>,
}

/// An object a dry run could not check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unchecked {
    pub object: ObjectRef,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeployReport {
    pub service: String,
    pub version: String,
    pub namespace: String,
    pub created: usize,
    pub configured: usize,
    pub unchanged: usize,
    pub pruned: usize,
    pub ready: bool,
    /// Dry run only: the objects behind the counts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changes: Option<Changes>,
    /// An admission webhook configuration of the set was created or changed:
    /// the objects applied with it went past it.
    #[serde(skip)]
    pub(crate) new_webhooks: bool,
    /// Objects the set no longer has, left in the cluster
    /// ([`crate::DeployAllReport`] reports them).
    #[serde(skip)]
    pub(crate) kept: Vec<KeptObject>,
}

/// An object left in the cluster although its service no longer has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptObject {
    /// The object (`v1 PersistentVolumeClaim apps/data`).
    pub object: String,
    pub reason: String,
}

impl KeptObject {
    fn all(results: &[DeleteResult]) -> Vec<Self> {
        results
            .iter()
            .filter_map(|r| match &r.action {
                DeleteAction::Kept(reason) => Some(Self {
                    object: r.object.to_string(),
                    reason: reason.clone(),
                }),
                _ => None,
            })
            .collect()
    }
}

/// What uninstalling a service did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Removal {
    /// Number of objects deleted.
    pub deleted: usize,
    pub kept: Vec<KeptObject>,
    /// Objects a dry run would delete.
    #[serde(skip)]
    pub would_delete: Vec<ObjectRef>,
}

/// Default options for deleting, until `cancel`.
pub(crate) fn delete_options(cancel: Option<&CancellationToken>) -> DeleteOptions {
    let mut out = DeleteOptions::default();
    out.wait.cancel = cancel.cloned();
    out
}

/// Whether `kind` is an admission webhook configuration.
pub(crate) fn is_webhook_kind(kind: &str) -> bool {
    matches!(
        kind,
        "MutatingWebhookConfiguration" | "ValidatingWebhookConfiguration"
    )
}

/// Apply `objects` (a rendered service) as the service's apply set,
/// prune what the previous version had and this one has not, then wait
/// until every workload is ready. With `own_namespace` the service's
/// namespace joins the set (unless the chart has it, it is a system
/// namespace, or it was there without kiti). A first installation stays incomplete in the set's record
/// until [`KubeClient::complete_set`]: hooks may follow.
pub async fn deploy_service(
    client: &KubeClient,
    svc: &ResolvedService,
    mut objects: Vec<DynamicObject>,
    own_namespace: bool,
    revision: Option<Revision>,
    opts: &DeployOptions,
) -> Result<DeployReport, ServiceError> {
    let ns_present = objects.iter().any(|o| {
        o.types.as_ref().is_some_and(|t| t.kind == "Namespace")
            && o.metadata.name.as_deref() == Some(svc.namespace.as_str())
    });
    // System namespaces exist already and must never join a service's set
    // (removing the service would try to delete them).
    if own_namespace
        && !ns_present
        && !kiti_kube::SYSTEM_NAMESPACES.contains(&svc.namespace.as_str())
    {
        if client.namespace_owner(&svc.namespace).await? == NamespaceOwner::Other {
            tracing::warn!(
                service = %svc.name(),
                namespace = %svc.namespace,
                "the namespace exists already: used, but not removed with the service"
            );
        } else {
            let ns: DynamicObject = serde_json::from_value(json!({
                "apiVersion": "v1", "kind": "Namespace", "metadata": {"name": svc.namespace},
            }))
            .expect("static namespace object");
            objects.insert(0, ns);
        }
    }
    let report = apply_inventory(
        client,
        &inventory_for(svc.name())?,
        &svc.namespace,
        objects,
        SetOf::Service {
            timeout: svc.timeout,
            revision,
        },
        opts,
    )
    .await?;
    Ok(DeployReport {
        service: svc.name().to_owned(),
        version: svc.entry.version.clone(),
        ..report
    })
}

/// Whose objects a set holds.
#[derive(Clone)]
pub(crate) enum SetOf {
    /// A service, with the time its objects have to become ready. Applying
    /// them does not finish its first installation: hooks may follow.
    Service {
        timeout: std::time::Duration,
        revision: Option<Revision>,
    },
    /// An extension.
    Extension,
}

/// Apply `objects` as the set `inventory` (default namespace `namespace`),
/// prune, then wait for a service's objects to be ready. `service` and
/// `version` of the report are left empty.
pub(crate) async fn apply_inventory(
    client: &KubeClient,
    inventory: &Inventory,
    namespace: &str,
    objects: Vec<DynamicObject>,
    what: SetOf,
    opts: &DeployOptions,
) -> Result<DeployReport, ServiceError> {
    // kiti renders these: a field their schemas do not know is a bug.
    let strict = matches!(what, SetOf::Extension);
    let mut planned = opts.planned.clone();
    // Extension objects: their CRDs may not exist yet, or be older.
    planned.skip_refused = strict;
    let set_opts = ApplySetOptions {
        apply: ApplyOptions {
            dry_run: opts.dry_run,
            strict,
            default_namespace: Some(namespace.to_owned()),
            planned,
            ..ApplyOptions::default()
        },
        prune: true,
        more_to_come: matches!(what, SetOf::Service { .. }),
        revision: match &what {
            SetOf::Service { revision, .. } => revision.clone(),
            SetOf::Extension => None,
        },
        delete: DeleteOptions {
            expected: opts.expected.clone(),
            ..delete_options(opts.cancel.as_ref())
        },
    };
    let report = client.apply_set(inventory, objects, &set_opts).await?;
    let count =
        |a: fn(&ApplyAction) -> bool| report.applied.iter().filter(|r| a(&r.action)).count();
    let mut out = DeployReport {
        service: String::new(),
        version: String::new(),
        namespace: namespace.to_owned(),
        created: count(|a| matches!(a, ApplyAction::Created)),
        configured: count(|a| matches!(a, ApplyAction::Configured)),
        unchanged: count(|a| matches!(a, ApplyAction::Unchanged)),
        pruned: report
            .pruned
            .iter()
            .filter(|p| matches!(p.action, DeleteAction::Deleted | DeleteAction::WouldDelete))
            .count(),
        ready: false,
        changes: opts.dry_run.then(|| changes(&report)),
        kept: KeptObject::all(&report.pruned),
        new_webhooks: report.applied.iter().any(|r| {
            is_webhook_kind(&r.object.kind)
                && matches!(r.action, ApplyAction::Created | ApplyAction::Configured)
        }),
    };
    let timeout = match what {
        SetOf::Service { timeout, .. } if !opts.dry_run => timeout,
        _ => return Ok(out),
    };
    let refs: Vec<ObjectRef> = report.applied.iter().map(|r| r.object.clone()).collect();
    let mut wait = WaitOptions::with_timeout(timeout);
    if let Some(c) = &opts.cancel {
        wait = wait.cancel_on(c.clone());
    }
    client.wait_ready(&refs, &wait).await?;
    out.ready = true;
    Ok(out)
}

/// The objects of a dry run's `report`, by what would happen to them.
fn changes(report: &ApplySetReport) -> Changes {
    let mut out = Changes::default();
    for r in &report.applied {
        let object = r.object.clone();
        match &r.action {
            ApplyAction::Created => out.create.push(object),
            ApplyAction::Configured => out.configure.push(object),
            ApplyAction::Unchanged => {}
            ApplyAction::DryRunSkipped(reason) => out.unchecked.push(Unchecked {
                object,
                reason: reason.clone(),
            }),
        }
    }
    out.prune = would_delete(&report.pruned);
    out
}

fn would_delete(results: &[DeleteResult]) -> Vec<ObjectRef> {
    results
        .iter()
        .filter(|r| r.action == DeleteAction::WouldDelete)
        .map(|r| r.object.clone())
        .collect()
}

/// Apply a service's `objects` once more, without pruning, and wait for
/// what changed. Webhook configurations are applied last in a set, and
/// their backends are part of it, so on first install the set's other
/// objects went past its admission webhooks: once the set and its post
/// hooks are done (the webhooks serve, with their CA), they pass through
/// them (a mutating webhook's defaults, a validating webhook's checks).
pub(crate) async fn reapply_through_webhooks(
    client: &KubeClient,
    svc: &ResolvedService,
    objects: Vec<DynamicObject>,
    opts: &DeployOptions,
) -> Result<(), ServiceError> {
    let set_opts = ApplySetOptions {
        apply: ApplyOptions {
            default_namespace: Some(svc.namespace.clone()),
            ..ApplyOptions::default()
        },
        prune: false,
        more_to_come: true,
        ..ApplySetOptions::default()
    };
    let changed: Vec<ObjectRef> = client
        .apply_set(&inventory_for(svc.name())?, objects, &set_opts)
        .await?
        .applied
        .into_iter()
        .filter(|r| r.action != ApplyAction::Unchanged)
        .map(|r| r.object)
        .collect();
    tracing::info!(
        service = %svc.name(),
        changed = changed.len(),
        "applied again through the service's new admission webhooks"
    );
    let mut wait = WaitOptions::with_timeout(svc.timeout);
    if let Some(c) = &opts.cancel {
        wait = wait.cancel_on(c.clone());
    }
    client.wait_ready(&changed, &wait).await?;
    Ok(())
}

/// Whether `service` is installed (has an apply-set record), if only in
/// part: there may be something to remove.
pub async fn is_installed(client: &KubeClient, service: &str) -> Result<bool, ServiceError> {
    Ok(recorded(client, service).await?.is_some())
}

/// The apply-set record of `service`. It is incomplete until a first deploy
/// went through to the end.
pub(crate) async fn recorded(
    client: &KubeClient,
    service: &str,
) -> Result<Option<InventoryRecord>, ServiceError> {
    Ok(client.inventory_record(&inventory_for(service)?).await?)
}

/// Delete everything the service installed; `None` when it was not
/// installed.
pub async fn remove_service(
    client: &KubeClient,
    service: &str,
    opts: &DeleteOptions,
) -> Result<Option<Removal>, ServiceError> {
    remove_inventory(client, &inventory_for(service)?, opts).await
}

/// Delete every member of `inv`; `None` when it has no record.
pub(crate) async fn remove_inventory(
    client: &KubeClient,
    inv: &Inventory,
    opts: &DeleteOptions,
) -> Result<Option<Removal>, ServiceError> {
    if client.inventory_objects(inv).await?.is_none() {
        return Ok(None);
    }
    let results = client.delete_set(inv, opts).await?;
    Ok(Some(Removal {
        deleted: results
            .iter()
            .filter(|r| r.action == DeleteAction::Deleted)
            .count(),
        kept: KeptObject::all(&results),
        would_delete: would_delete(&results),
    }))
}

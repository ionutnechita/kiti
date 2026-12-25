// SPDX-License-Identifier: Apache-2.0
//! Applying a rendered service to the cluster and removing it again.

use kiti_kube::{
    ApplyAction, ApplyOptions, ApplySetOptions, DeleteAction, DeleteOptions, DynamicObject,
    Inventory, KubeClient, ObjectRef, WaitOptions,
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
}

/// Apply `objects` (a rendered service) as the service's apply set,
/// prune what the previous version had and this one has not, then wait
/// until every workload is ready. With `own_namespace` the service's
/// namespace joins the set (unless the chart has it or it is a system
/// namespace).
pub async fn deploy_service(
    client: &KubeClient,
    svc: &ResolvedService,
    mut objects: Vec<DynamicObject>,
    own_namespace: bool,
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
        let ns: DynamicObject = serde_json::from_value(json!({
            "apiVersion": "v1", "kind": "Namespace", "metadata": {"name": svc.namespace},
        }))
        .expect("static namespace object");
        objects.insert(0, ns);
    }
    let report = apply_inventory(
        client,
        &inventory_for(svc.name())?,
        &svc.namespace,
        objects,
        Some(svc.timeout),
        false,
        opts,
    )
    .await?;
    Ok(DeployReport {
        service: svc.name().to_owned(),
        version: svc.entry.version.clone(),
        ..report
    })
}

/// Apply `objects` as the set `inventory` (default namespace `namespace`),
/// prune, then wait up to `timeout` for every object to be ready (no wait
/// without one). `strict`: refuse fields the objects' schemas do not know
/// (objects kiti renders). `service` and `version` of the report are left
/// empty.
pub(crate) async fn apply_inventory(
    client: &KubeClient,
    inventory: &Inventory,
    namespace: &str,
    objects: Vec<DynamicObject>,
    timeout: Option<std::time::Duration>,
    strict: bool,
    opts: &DeployOptions,
) -> Result<DeployReport, ServiceError> {
    let set_opts = ApplySetOptions {
        apply: ApplyOptions {
            dry_run: opts.dry_run,
            strict,
            default_namespace: Some(namespace.to_owned()),
            ..ApplyOptions::default()
        },
        prune: true,
        ..ApplySetOptions::default()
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
    };
    let Some(timeout) = timeout.filter(|_| !opts.dry_run) else {
        return Ok(out);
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

/// Whether `service` is installed (has an apply-set record).
pub async fn is_installed(client: &KubeClient, service: &str) -> Result<bool, ServiceError> {
    Ok(client
        .inventory_objects(&inventory_for(service)?)
        .await?
        .is_some())
}

/// Delete everything the service installed. Returns the number of objects
/// deleted; 0 when it was not installed.
pub async fn remove_service(client: &KubeClient, service: &str) -> Result<usize, ServiceError> {
    remove_inventory(client, &inventory_for(service)?).await
}

/// Delete every member of `inv`; 0 when it has no record.
pub(crate) async fn remove_inventory(
    client: &KubeClient,
    inv: &Inventory,
) -> Result<usize, ServiceError> {
    if client.inventory_objects(inv).await?.is_none() {
        return Ok(0);
    }
    let results = client.delete_set(inv, &DeleteOptions::default()).await?;
    Ok(results
        .iter()
        .filter(|r| matches!(r.action, DeleteAction::Deleted))
        .count())
}

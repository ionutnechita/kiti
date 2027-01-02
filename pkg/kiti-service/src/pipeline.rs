// SPDX-License-Identifier: Apache-2.0
//! `kiti service list|build|deploy|remove`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use kiti_api::v1alpha1::CatalogService;
use kiti_config::LoadedKit;
use kiti_core::Workspace;
use kiti_kube::{
    ApplyOptions, DeleteOptions, Expected, Inventory, InventoryRecord, KubeClient, ObjectRef,
    Revision, WaitOptions,
};
use kiti_nodes::UnknownHosts;
use serde::Serialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::access::ClusterAccess;
use crate::deploy::{
    DeployOptions, DeployReport, KeptObject, Removal, Unchecked, delete_options, deploy_service,
    inventory_for, is_installed, is_webhook_kind, reapply_through_webhooks, recorded,
    remove_service,
};
use crate::executor::{Stage, run_service_spec};
use crate::extensions;
use crate::mirror::pull_chart;
use crate::render::{HookStep, RenderOptions, RenderedService, render_service};
use crate::values::{with_placeholders, with_secrets};
use crate::{
    ResolvedService, ServiceError, fetch_local, images_in, load_catalogs, resolve_in, source, tls,
};
use kiti_day0::{MirroredImage, mirror_images, oci_client};

/// The kit's services and those its extensions need, resolved against
/// its catalogs.
pub fn selected(loaded: &LoadedKit) -> Result<Vec<ResolvedService>, ServiceError> {
    resolve_selection(loaded, &load_catalogs(loaded)?)
}

fn resolve_selection(
    loaded: &LoadedKit,
    catalogs: &[crate::Catalog],
) -> Result<Vec<ResolvedService>, ServiceError> {
    let spec = &loaded.kit.spec;
    let mut selection = extensions::selection(&spec.services.selected, &spec.extensions)?;
    // `valuesFiles` are relative to the kit.
    for s in &mut selection {
        for f in &mut s.values_files {
            *f = loaded.base_dir.join(&*f);
        }
    }
    resolve_in(
        &selection,
        catalogs,
        Some(spec.cluster.provider_name()),
        &crate::executor_context(loaded),
    )
}

/// Every service name in the kit's catalogs, in the order to remove them:
/// dependents before what they depend on, so that operators outlive their
/// custom resources.
fn catalog_names(loaded: &LoadedKit) -> Result<Vec<String>, ServiceError> {
    let catalogs = load_catalogs(loaded)?;
    // A later catalog's entry overrides an earlier one.
    let deps = catalogs
        .iter()
        .flat_map(|c| c.catalog.spec.services.iter())
        .map(|s| (s.name.as_str(), s.depends_on.as_slice()))
        .collect();
    Ok(removal_order(&deps))
}

/// Names of `deps` (name to `dependsOn`), each after every name that
/// depends on it; otherwise by name. Unknown dependencies and cycles are
/// ignored.
fn removal_order(deps: &BTreeMap<&str, &[String]>) -> Vec<String> {
    fn visit<'a>(
        name: &'a str,
        deps: &BTreeMap<&'a str, &'a [String]>,
        seen: &mut BTreeSet<&'a str>,
        out: &mut Vec<String>,
    ) {
        let Some((&name, ds)) = deps.get_key_value(name) else {
            return;
        };
        if !seen.insert(name) {
            return;
        }
        for d in *ds {
            visit(d, deps, seen, out);
        }
        out.push(name.to_owned());
    }
    let (mut seen, mut out) = (BTreeSet::new(), Vec::new());
    for name in deps.keys() {
        visit(name, deps, &mut seen, &mut out);
    }
    out.reverse();
    out
}

/// Local copy of the chart or manifests (OCI charts pulled into the cache);
/// `None` for a service made only of executor steps.
async fn materialize(
    loaded: &LoadedKit,
    svc: &ResolvedService,
    oci: Option<&kiti_oci::Client>,
) -> Result<Option<PathBuf>, ServiceError> {
    let ws = Workspace::new(&loaded.base_dir);
    if let Some(p) = fetch_local(loaded, svc).await? {
        return Ok(Some(p));
    }
    let Some(reference) = source(svc).and_then(|s| s.oci.as_deref()) else {
        return Ok(None);
    };
    let anonymous;
    let client = if let Some(c) = oci {
        c
    } else {
        // Deploy: the chart is normally cached by `build` already. With
        // the Day-0 registry set up, its client carries the kit's proxy
        // and upstream logins.
        anonymous = match kiti_day0::existing_registry_access(loaded)? {
            Some(a) => oci_client(&a)?,
            None => kiti_oci::Client::new(kiti_oci::ClientOptions::default())?,
        };
        &anonymous
    };
    pull_chart(client, reference, &ws.cache_dir())
        .await
        .map(Some)
}

/// Template variables of a service's executor specs.
fn spec_vars(svc: &ResolvedService, values: Value) -> BTreeMap<String, Value> {
    BTreeMap::from([
        ("service".to_owned(), Value::from(svc.name())),
        ("namespace".to_owned(), Value::from(svc.namespace.as_str())),
        (
            "version".to_owned(),
            Value::from(svc.entry.version.as_str()),
        ),
        ("values".to_owned(), crate::resolve::without_nulls(values)),
    ])
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceListing {
    pub name: String,
    pub version: String,
    pub namespace: String,
    pub description: Option<String>,
    pub selected: bool,
    /// `None` when the cluster was not reachable.
    pub installed: Option<bool>,
    /// Its first deploy has not finished: the next one repeats it.
    pub incomplete: bool,
}

/// Catalog entries (default versions), what the kit selects, and what the
/// cluster has installed (when it was built).
pub async fn list(loaded: &LoadedKit) -> Result<Vec<ServiceListing>, ServiceError> {
    let catalogs = load_catalogs(loaded)?;
    let chosen = resolve_selection(loaded, &catalogs)?;
    let access = ClusterAccess::for_kit(loaded);
    let client = if access.is_available() {
        access.client().await.ok()
    } else {
        None
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for c in catalogs.iter().rev() {
        for s in &c.catalog.spec.services {
            if !seen.insert(s.name.clone()) {
                continue;
            }
            let pick = chosen.iter().find(|r| r.name() == s.name);
            let record = match &client {
                Some(k) => recorded(k, &s.name).await.ok(),
                None => None,
            };
            out.push(ServiceListing {
                name: s.name.clone(),
                version: pick.map_or_else(|| s.version.clone(), |p| p.entry.version.clone()),
                namespace: pick.map_or_else(|| s.namespace.clone(), |p| p.namespace.clone()),
                description: s.description.clone(),
                selected: pick.is_some(),
                installed: record.as_ref().map(Option::is_some),
                incomplete: record.flatten().is_some_and(|r| r.incomplete),
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceBuild {
    pub service: String,
    pub version: String,
    pub objects: usize,
    pub images: Vec<MirroredImage>,
}

/// Fetch, render and mirror every selected service's images into the
/// Day-0 registry, so `deploy` needs no internet access. Secret
/// placeholders in values render as a fixed string: nothing `build`
/// produces holds a secret. A service's executor `build` spec runs first.
/// Charts render for `kube_version`, the cluster's, or for Helm's default
/// when the kit does not tell it. `unknown` is for the nodes the `build`
/// specs run on.
pub async fn build(
    loaded: &LoadedKit,
    kube_version: Option<&str>,
    unknown: UnknownHosts,
) -> Result<Vec<ServiceBuild>, ServiceError> {
    let access = kiti_day0::registry_access(loaded)?;
    let oci = oci_client(&access)?;
    let mut out = Vec::new();
    for svc in selected(loaded)? {
        let values = with_placeholders(&svc.values);
        if let Some(spec) = svc.entry.executor.as_ref().and_then(|e| e.build.as_ref()) {
            let vars = spec_vars(&svc, values.clone());
            run_service_spec(
                loaded,
                svc.name(),
                Stage::Build(unknown),
                svc.base_dir.as_deref(),
                spec,
                vars,
            )
            .await?;
        }
        let rendered = match materialize(loaded, &svc, Some(&oci)).await? {
            Some(local) => {
                let ro = RenderOptions {
                    kube_version: kube_version.map(str::to_owned),
                    context: crate::executor_context(loaded),
                    ..RenderOptions::default()
                };
                render_service(&svc, &local, values, ro)?
            }
            None => RenderedService::default(),
        };
        let mut images = images_in(rendered.all_objects().map(|o| &o.data));
        images.extend(svc.entry.images.iter().cloned());
        let mirrored = mirror_images(&oci, &access, &images).await?;
        out.push(ServiceBuild {
            service: svc.name().to_owned(),
            version: svc.entry.version.clone(),
            objects: rendered.all_objects().count(),
            images: mirrored,
        });
    }
    Ok(out)
}

/// Helm's `lookup` against the live cluster: one object (empty map when
/// absent) or, with an empty name, a list (all namespaces with an empty
/// namespace). Runs on a blocking thread (rendering is synchronous).
fn lookup_fn(client: Arc<KubeClient>, rt: tokio::runtime::Handle) -> kiti_helm::LookupFn {
    Arc::new(move |api_version, kind, namespace, name| {
        let ns = (!namespace.is_empty()).then_some(namespace);
        rt.block_on(async {
            if name.is_empty() {
                let items = client
                    .list(api_version, kind, ns)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(items.map_or_else(
                    || json!({}),
                    |items| {
                        json!({
                            "apiVersion": api_version,
                            "kind": format!("{kind}List"),
                            "metadata": {},
                            "items": items,
                        })
                    },
                ))
            } else {
                let obj = client
                    .get(&ObjectRef::new(api_version, kind, ns, name))
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(obj.map_or_else(
                    || json!({}),
                    |o| serde_json::to_value(o).expect("object serializes"),
                ))
            }
        })
    })
}

/// Render for `deploy`: secrets resolved, `lookup` and
/// `.Capabilities` backed by the cluster. Also the revision this is of a
/// chart, given the `record` of the deploy before.
async fn render_live(
    loaded: &LoadedKit,
    svc: &ResolvedService,
    client: &Arc<KubeClient>,
    caps: &(String, Vec<String>),
    record: Option<InventoryRecord>,
) -> Result<(RenderedService, Option<Revision>), ServiceError> {
    let Some(local) = materialize(loaded, svc, None).await? else {
        return Ok((RenderedService::default(), None));
    };
    let values = with_secrets(svc.name(), &svc.values, &loaded.base_dir)?;
    let mut ro = RenderOptions {
        upgrade: is_upgrade(record.as_ref()),
        revision: 1,
        kube_version: Some(caps.0.clone()),
        api_versions: caps.1.clone(),
        lookup: Some(lookup_fn(client.clone(), tokio::runtime::Handle::current())),
        context: crate::executor_context(loaded),
    };
    let svc = svc.clone();
    tokio::task::spawn_blocking(move || {
        let revision = match svc.entry.chart {
            Some(_) => Some(crate::revision::next(&svc, &local, record.as_ref())?),
            None => None,
        };
        if let Some(r) = &revision {
            ro.revision = r.number;
        }
        Ok((render_service(&svc, &local, values, ro)?, revision))
    })
    .await
    .expect("render task panicked")
}

/// A first deploy that did not finish is repeated as an install.
fn is_upgrade(record: Option<&InventoryRecord>) -> bool {
    record.is_some_and(|r| !r.incomplete)
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeployAllReport {
    pub deployed: Vec<DeployReport>,
    /// Services removed because the kit no longer selects them.
    pub removed: Vec<String>,
    /// By service: objects it no longer has (pruned or removed with it) that
    /// were left in the cluster.
    pub kept: BTreeMap<String, Vec<KeptObject>>,
    /// Dry run only: what removing each of `removed` would delete.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removals: Option<Vec<SetRemoval>>,
    /// Dry run only: what only the real run does or decides.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// The objects a removal would delete.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetRemoval {
    pub service: String,
    pub delete: Vec<ObjectRef>,
}

/// What no dry run can tell, whatever the kit.
const DRY_RUN_LIMITS: &str = "objects to delete are chosen from what the cluster holds now: \
    the real run checks again just before deleting, removing a `helm.sh/resource-policy: keep` \
    annotation in the same deploy can delete what is shown as staying, and deleting a Namespace \
    or a CRD takes along what is in it";

async fn run_hooks(
    client: &KubeClient,
    svc: &ResolvedService,
    hooks: &[HookStep],
    opts: &DeployOptions,
) -> Result<(), ServiceError> {
    // A dry run cannot validate hooks: they depend on objects (namespace,
    // service accounts) that do not exist yet.
    if opts.dry_run {
        return Ok(());
    }
    if !hooks.is_empty() {
        ensure_namespace(client, &svc.namespace).await?;
    }
    // Helm deletes `hook-succeeded` hooks once every hook of the phase
    // succeeded (a Job hook may need a ServiceAccount hook).
    let mut succeeded = Vec::new();
    for h in hooks {
        let apply = ApplyOptions {
            default_namespace: Some(svc.namespace.clone()),
            ..ApplyOptions::default()
        };
        if h.delete_before {
            let refs = refs_of(&h.objects, &svc.namespace)?;
            delete_hook_objects(client, refs, opts).await?;
        }
        let applied = client.apply(h.objects.clone(), &apply).await?;
        let refs: Vec<ObjectRef> = applied.into_iter().map(|r| r.object).collect();
        if let Err(e) = wait_hook(client, svc, &refs, opts).await {
            // As Helm does: `hook-failed` for this hook, `hook-succeeded`
            // for those before it, which did succeed. A cancelled hook has
            // not failed: the next deploy waits for it again.
            if is_hook_failure(&e) {
                let failed = if h.delete_on_failure {
                    refs
                } else {
                    Vec::new()
                };
                for refs in [failed, succeeded] {
                    if let Err(error) = delete_hook_objects(client, refs, opts).await {
                        tracing::warn!(service = %svc.name(), hook = %h.name, %error,
                            "cannot clean up after the failed hook");
                    }
                }
            }
            return Err(e);
        }
        if h.delete_on_success {
            succeeded.extend(refs);
        }
        tracing::info!(service = %svc.name(), hook = %h.name, "hook done");
    }
    delete_hook_objects(client, succeeded, opts).await
}

/// Wait until the objects of one hook are ready, its Jobs and Pods complete.
async fn wait_hook(
    client: &KubeClient,
    svc: &ResolvedService,
    refs: &[ObjectRef],
    opts: &DeployOptions,
) -> Result<(), ServiceError> {
    let (runs, others): (Vec<ObjectRef>, Vec<ObjectRef>) = refs
        .iter()
        .cloned()
        .partition(|r| matches!(r.kind.as_str(), "Job" | "Pod"));
    let mut wait = WaitOptions::with_timeout(svc.timeout);
    if let Some(c) = &opts.cancel {
        wait = wait.cancel_on(c.clone());
    }
    client.wait_ready(&others, &wait).await?;
    for run in &runs {
        wait_hook_run(client, run, svc.timeout, opts.cancel.as_ref()).await?;
    }
    Ok(())
}

/// Whether a hook failed or ran out of time, rather than kiti being
/// cancelled.
fn is_hook_failure(e: &ServiceError) -> bool {
    use kiti_kube::KubeError::{WaitFailed, WaitTimeout};
    matches!(
        e,
        ServiceError::HookFailed { .. }
            | ServiceError::Kube(WaitFailed { .. } | WaitTimeout { .. })
    )
}

/// Delete objects of hooks, as a delete policy asks. Never CRDs, like Helm:
/// every custom resource of theirs would go with them.
async fn delete_hook_objects(
    client: &KubeClient,
    mut refs: Vec<ObjectRef>,
    opts: &DeployOptions,
) -> Result<(), ServiceError> {
    refs.retain(|r| r.kind != "CustomResourceDefinition");
    if !refs.is_empty() {
        let mut delete = DeleteOptions::default();
        delete.wait.cancel.clone_from(&opts.cancel);
        client.delete(refs, &delete).await?;
    }
    Ok(())
}

/// Wait for a hook Job or Pod to complete. One that disappears after it was
/// created counts as finished, as in Helm (a Job is removed by
/// `ttlSecondsAfterFinished`). API errors say nothing about the hook: they
/// count as "not complete yet", unless access is denied.
async fn wait_hook_run(
    client: &KubeClient,
    run: &ObjectRef,
    timeout: std::time::Duration,
    cancel: Option<&CancellationToken>,
) -> Result<(), ServiceError> {
    let failed = |reason| ServiceError::HookFailed {
        hook: run.to_string(),
        reason,
    };
    let deadline = tokio::time::Instant::now() + timeout;
    let mut last = "no answer from the API server".to_owned();
    let mut warned = false;
    let poll = async {
        while let Ok(got) = tokio::time::timeout_at(deadline, client.get(run)).await {
            match got {
                Ok(None) => return Ok(()),
                Ok(Some(obj)) => {
                    let value = serde_json::to_value(&obj).expect("object serializes");
                    match kiti_kube::completion(&value) {
                        kiti_kube::Readiness::Ready => return Ok(()),
                        kiti_kube::Readiness::Failed(why) => return Err(failed(why)),
                        kiti_kube::Readiness::Pending(why) => last = why,
                    }
                }
                Err(e) if e.is_denied() => return Err(e.into()),
                Err(e) => {
                    last = format!("API error: {}", e.with_cause());
                    if !warned {
                        tracing::warn!(hook = %run, "{last}; asking again until the timeout");
                        warned = true;
                    }
                }
            }
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        let secs = timeout.as_secs();
        Err(failed(format!("not complete after {secs}s: {last}")))
    };
    match cancel {
        Some(c) => tokio::select! {
            r = poll => r,
            () = c.cancelled() => Err(ServiceError::Cancelled),
        },
        None => poll.await,
    }
}

/// Create `name` if missing. Never re-applied when it exists: an apply
/// without the set's labels would drop them (server-side apply ownership).
pub(crate) async fn ensure_namespace(client: &KubeClient, name: &str) -> Result<(), ServiceError> {
    if client
        .get(&ObjectRef::new("v1", "Namespace", None, name))
        .await?
        .is_some()
    {
        return Ok(());
    }
    let ns: kiti_kube::DynamicObject = serde_json::from_value(serde_json::json!({
        "apiVersion": "v1", "kind": "Namespace", "metadata": {"name": name},
    }))
    .expect("static namespace object");
    client.apply(vec![ns], &ApplyOptions::default()).await?;
    Ok(())
}

fn refs_of(
    objects: &[kiti_kube::DynamicObject],
    namespace: &str,
) -> Result<Vec<ObjectRef>, ServiceError> {
    objects
        .iter()
        .map(|o| {
            let mut r = ObjectRef::from_object(o)?;
            if r.namespace.is_none() && !is_cluster_scoped(&r.kind) {
                r.namespace = Some(namespace.to_owned());
            }
            Ok(r)
        })
        .collect()
}

/// Cluster-scoped kinds that commonly appear in hooks.
fn is_cluster_scoped(kind: &str) -> bool {
    matches!(
        kind,
        "Namespace"
            | "ClusterRole"
            | "ClusterRoleBinding"
            | "CustomResourceDefinition"
            | "ValidatingWebhookConfiguration"
            | "MutatingWebhookConfiguration"
            | "PriorityClass"
            | "StorageClass"
            | "IngressClass"
    )
}

/// Deploy every selected service in dependency order (hooks included,
/// then the service's executor `deploy` spec), apply each extension's
/// objects once the services it needs are ready, then remove extension
/// objects and services the kit no longer has. A dry run changes nothing and
/// reports what a real run would do; it runs neither hooks nor executor
/// specs.
pub async fn deploy(
    loaded: &LoadedKit,
    dry_run: bool,
    cancel: Option<CancellationToken>,
) -> Result<DeployAllReport, ServiceError> {
    let client = Arc::new(ClusterAccess::for_kit(loaded).client().await?);
    let caps = (
        client.server_version().await?.git_version,
        client.api_versions().await?,
    );
    let mut opts = DeployOptions {
        dry_run,
        cancel,
        ..DeployOptions::default()
    };
    let mut notes = Vec::new();
    let services = selected(loaded)?;
    let namespace_of = |name: &str| {
        services
            .iter()
            .find(|s| s.name() == name)
            .map_or_else(String::new, |s| s.namespace.clone())
    };
    let mut sets = kiti_extensions::object_sets(&loaded.kit.spec.extensions, namespace_of);
    let mut issuer_pem = None;
    if dry_run {
        sets.extend(tls::issuer_preview(&services));
    } else if let Some((set, pem)) = tls::issuer_set(loaded, &services)? {
        sets.push(set);
        issuer_pem = Some(pem);
    }
    let mut ready = BTreeSet::new();
    let mut deployed = Vec::new();
    for (i, svc) in services.iter().enumerate() {
        // A namespace shared by several services belongs to the first one
        // (a dependency, usually): removing a dependent keeps it.
        let own_namespace = !services[..i].iter().any(|s| s.namespace == svc.namespace);
        let record = recorded(&client, svc.name()).await?;
        let upgrade = is_upgrade(record.as_ref());
        let (RenderedService { objects, pre, post }, revision) =
            render_live(loaded, svc, &client, &caps, record).await?;
        let mut objects = objects;
        objects.splice(
            0..0,
            tls::issue_certificates(&client, svc, &opts, issuer_pem.as_deref()).await?,
        );
        let again = (!dry_run
            && objects
                .iter()
                .any(|o| o.types.as_ref().is_some_and(|t| is_webhook_kind(&t.kind))))
        .then(|| objects.clone());
        run_hooks(&client, svc, &pre, &opts).await?;
        if dry_run {
            if !pre.is_empty() || !post.is_empty() {
                notes.push(format!(
                    "{}: {} hooks not run; what they create or delete is not shown",
                    svc.name(),
                    pre.len() + post.len()
                ));
            }
            if svc
                .entry
                .executor
                .as_ref()
                .is_some_and(|e| e.deploy.is_some())
            {
                notes.push(format!("{}: its deploy spec is not run", svc.name()));
            }
            if !svc.tls.is_empty() {
                opts.planned.add_kind("cert-manager.io", "Certificate");
            }
        }
        let planned = dry_run.then(|| objects.clone());
        let report = deploy_service(&client, svc, objects, own_namespace, revision, &opts).await?;
        if let Some(objects) = planned {
            let changed: Vec<ObjectRef> = report.changes.as_ref().map_or_else(Vec::new, |c| {
                c.create.iter().chain(&c.configure).cloned().collect()
            });
            opts.planned.add(&objects, &changed);
            if own_namespace {
                // The service's namespace, which `deploy_service` adds.
                opts.planned.add(&[namespace_object(&svc.namespace)], &[]);
            }
            expect(&report, &inventory_for(svc.name())?, &mut opts.expected);
        }
        let new_webhooks = report.new_webhooks;
        deployed.push(report);
        run_hooks(&client, svc, &post, &opts).await?;
        if let Some(objects) = again.filter(|_| new_webhooks || !upgrade) {
            reapply_through_webhooks(&client, svc, objects, &opts).await?;
        }
        if !dry_run && !upgrade {
            client.complete_set(&inventory_for(svc.name())?).await?;
        }
        if !dry_run && let Some(spec) = svc.entry.executor.as_ref().and_then(|e| e.deploy.as_ref())
        {
            let values = with_secrets(svc.name(), &svc.values, &loaded.base_dir)?;
            let vars = spec_vars(svc, values);
            run_service_spec(
                loaded,
                svc.name(),
                Stage::Deploy,
                svc.base_dir.as_deref(),
                spec,
                vars,
            )
            .await?;
        }
        ready.insert(svc.name());
        // Each set once, right after the last service it needs.
        for set in &sets {
            if set.after.contains(&svc.name()) && set.after.iter().all(|a| ready.contains(a)) {
                let ns = namespace_of(set.after[0]);
                let mut report = extensions::apply_set(&client, set, &ns, &opts).await?;
                if dry_run {
                    if set.name == tls::ISSUER_SET {
                        not_compared(&mut report);
                    }
                    let inv = Inventory::new(&report.service)?;
                    expect(&report, &inv, &mut opts.expected);
                }
                deployed.push(report);
            }
        }
    }
    let mut kept: BTreeMap<_, _> = deployed
        .iter_mut()
        .map(|d| (d.service.clone(), std::mem::take(&mut d.kept)))
        .collect();
    let mut removed = Vec::new();
    let mut removals = dry_run.then(Vec::new);
    let keep: Vec<&str> = sets.iter().map(|s| s.name).collect();
    let mut delete = DeleteOptions {
        dry_run,
        expected: opts.expected.clone(),
        ..delete_options(opts.cancel.as_ref())
    };
    let mut gone = extensions::prune_sets(&client, &keep, &mut delete).await?;
    let keep: BTreeSet<&str> = services.iter().map(ResolvedService::name).collect();
    let known = catalog_names(loaded)?;
    warn_orphans(&client, &known).await;
    for name in known {
        if !keep.contains(name.as_str())
            && let Some(r) = remove_one(loaded, &client, &name, &delete).await?
        {
            if dry_run && remove_spec(loaded, &name)?.is_some() {
                notes.push(format!("{name}: its remove spec is not run"));
            }
            for o in &r.would_delete {
                delete.expected.deleted(o);
            }
            gone.push((name, r));
        }
    }
    for (name, r) in gone {
        kept.insert(name.clone(), r.kept);
        if let Some(removals) = &mut removals {
            removals.push(SetRemoval {
                service: name.clone(),
                delete: r.would_delete,
            });
        }
        removed.push(name);
    }
    kept.retain(|_, objects| !objects.is_empty());
    if dry_run {
        notes.push(DRY_RUN_LIMITS.to_owned());
    }
    Ok(DeployAllReport {
        deployed,
        removed,
        kept,
        removals,
        notes,
    })
}

/// Record what the set `inventory` would have applied and pruned, for the
/// steps after it.
fn expect(report: &DeployReport, inventory: &Inventory, expected: &mut Expected) {
    let Some(changes) = &report.changes else {
        return;
    };
    for r in &changes.prune {
        expected.deleted(r);
    }
    // Unchanged members carry the set's label already.
    let unchecked = changes.unchecked.iter().map(|u| &u.object);
    for r in changes
        .create
        .iter()
        .chain(&changes.configure)
        .chain(unchecked)
    {
        expected.applied(r, inventory.name());
    }
}

/// The issuer's Secret and `ClusterIssuer` were applied without their
/// content: say so for those that exist.
fn not_compared(report: &mut DeployReport) {
    let Some(changes) = &mut report.changes else {
        return;
    };
    let existing = std::mem::take(&mut changes.configure);
    changes
        .unchecked
        .extend(existing.into_iter().map(|object| Unchecked {
            object,
            reason: "its content is not compared".to_owned(),
        }));
    report.configured = 0;
}

fn namespace_object(name: &str) -> kiti_kube::DynamicObject {
    serde_json::from_value(json!({
        "apiVersion": "v1", "kind": "Namespace", "metadata": {"name": name},
    }))
    .expect("static namespace object")
}

/// A service dropped together with its catalog is left installed, as
/// nothing says it was this kit's: say so.
async fn warn_orphans(client: &KubeClient, known: &[String]) {
    let sets = match client.inventory_names().await {
        Ok(sets) => sets,
        Err(e) => {
            tracing::warn!(error = %e, "cannot look for services no catalog names");
            return;
        }
    };
    for name in sets.iter().filter_map(|s| s.strip_prefix("svc-")) {
        if !known.iter().any(|k| k == name) {
            tracing::warn!(
                service = name,
                "installed, but in none of the kit's catalogs: left as is; \
                 `kiti service remove {name}` removes it"
            );
        }
    }
}

/// The catalog entry (default version) and catalog directory of `name`,
/// when it has an executor `remove` spec.
fn remove_spec(
    loaded: &LoadedKit,
    name: &str,
) -> Result<Option<(CatalogService, Option<PathBuf>)>, ServiceError> {
    let entry = load_catalogs(loaded)?.into_iter().rev().find_map(|c| {
        let s = c
            .catalog
            .spec
            .services
            .iter()
            .find(|s| s.name == name)?
            .clone();
        Some((s, c.base_dir))
    });
    Ok(entry.filter(|(e, _)| e.executor.as_ref().is_some_and(|e| e.remove.is_some())))
}

/// Run the service's executor `remove` spec (its default catalog entry),
/// then delete what it installed. `None` when it was not installed. A dry
/// run runs no spec.
async fn remove_one(
    loaded: &LoadedKit,
    client: &KubeClient,
    name: &str,
    opts: &DeleteOptions,
) -> Result<Option<Removal>, ServiceError> {
    if !is_installed(client, name).await? {
        return Ok(None);
    }
    if !opts.dry_run
        && let Some((entry, base)) = remove_spec(loaded, name)?
        && let Some(spec) = entry.executor.as_ref().and_then(|e| e.remove.as_ref())
    {
        let vars = BTreeMap::from([
            ("service".to_owned(), Value::from(name)),
            (
                "namespace".to_owned(),
                Value::from(entry.namespace.as_str()),
            ),
            ("version".to_owned(), Value::from(entry.version.as_str())),
        ]);
        // Whatever stops the removal must do so before the spec runs.
        let check = DeleteOptions {
            dry_run: true,
            ..opts.clone()
        };
        client.delete_set(&inventory_for(name)?, &check).await?;
        run_service_spec(loaded, name, Stage::Remove, base.as_deref(), spec, vars).await?;
    }
    remove_service(client, name, opts).await
}

/// Uninstall one service; `None` when it was not installed.
pub async fn remove(loaded: &LoadedKit, name: &str) -> Result<Option<Removal>, ServiceError> {
    let client = ClusterAccess::for_kit(loaded).client().await?;
    remove_one(loaded, &client, name, &DeleteOptions::default()).await
}

#[cfg(test)]
mod hook_tests;

#[cfg(test)]
mod install_tests;

#[cfg(test)]
mod namespace_tests;

#[cfg(test)]
mod preview_tests;

#[cfg(test)]
mod removal_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependents_are_removed_first() {
        let op = vec!["rook-ceph".to_owned()];
        let cm = vec!["cert-manager".to_owned()];
        let none: Vec<String> = Vec::new();
        let missing = vec!["gone".to_owned()];
        let deps = BTreeMap::from([
            ("akri", none.as_slice()),
            ("cert-manager", none.as_slice()),
            ("kube-prometheus-stack", cm.as_slice()),
            ("rook-ceph", none.as_slice()),
            ("rook-ceph-cluster", op.as_slice()),
            ("x", missing.as_slice()),
        ]);
        assert_eq!(
            removal_order(&deps),
            [
                "x",
                "rook-ceph-cluster",
                "rook-ceph",
                "kube-prometheus-stack",
                "cert-manager",
                "akri"
            ]
        );
    }
}

// SPDX-License-Identifier: Apache-2.0
//! `kiti service list|build|deploy|remove`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use kiti_config::LoadedKit;
use kiti_core::Workspace;
use kiti_kube::{ApplyOptions, DeleteOptions, KubeClient, ObjectRef, WaitOptions};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::deploy::{DeployOptions, DeployReport, deploy_service, is_installed, remove_service};
use crate::extensions;
use crate::mirror::pull_chart;
use crate::render::{HookStep, RenderedService, render_service};
use crate::{
    ResolvedService, ServiceError, fetch_local, images_in, load_catalogs, resolve, source,
};
use kiti_day0::{MirroredImage, mirror_images, oci_client};

/// The admin kubeconfig every provider writes.
pub fn kubeconfig_path(loaded: &LoadedKit) -> PathBuf {
    Workspace::new(&loaded.base_dir)
        .run_dir()
        .join("kubeconfig")
}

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
    resolve(
        &extensions::selection(&spec.services.selected, &spec.extensions)?,
        catalogs,
    )
}

/// Every service name in the kit's catalogs.
fn catalog_names(loaded: &LoadedKit) -> Result<BTreeSet<String>, ServiceError> {
    Ok(load_catalogs(loaded)?
        .iter()
        .flat_map(|c| c.catalog.spec.services.iter().map(|s| s.name.clone()))
        .collect())
}

/// Local copy of the chart or manifests (OCI charts pulled into the cache).
async fn materialize(
    loaded: &LoadedKit,
    svc: &ResolvedService,
    oci: Option<&kiti_oci::Client>,
) -> Result<PathBuf, ServiceError> {
    let ws = Workspace::new(&loaded.base_dir);
    if let Some(p) = fetch_local(&ws, svc).await? {
        return Ok(p);
    }
    let reference = source(svc).oci.as_deref().expect("validated: one source");
    let anonymous;
    let client = if let Some(c) = oci {
        c
    } else {
        // Deploy: the chart is normally cached by `build` already.
        anonymous = kiti_oci::Client::new(kiti_oci::ClientOptions::default())?;
        &anonymous
    };
    pull_chart(client, reference, &ws.cache_dir()).await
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
}

/// Catalog entries (default versions), what the kit selects, and what the
/// cluster has installed (when a kubeconfig exists).
pub async fn list(loaded: &LoadedKit) -> Result<Vec<ServiceListing>, ServiceError> {
    let catalogs = load_catalogs(loaded)?;
    let chosen = resolve_selection(loaded, &catalogs)?;
    let kc = kubeconfig_path(loaded);
    let client = if kc.exists() {
        KubeClient::from_kubeconfig_file(&kc, None).await.ok()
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
            let installed = match &client {
                Some(k) => is_installed(k, &s.name).await.ok(),
                None => None,
            };
            out.push(ServiceListing {
                name: s.name.clone(),
                version: pick.map_or_else(|| s.version.clone(), |p| p.entry.version.clone()),
                namespace: pick.map_or_else(|| s.namespace.clone(), |p| p.namespace.clone()),
                description: s.description.clone(),
                selected: pick.is_some(),
                installed,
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
/// Day-0 registry, so `deploy` needs no internet access.
pub async fn build(loaded: &LoadedKit) -> Result<Vec<ServiceBuild>, ServiceError> {
    let access = kiti_day0::registry_access(loaded)?;
    let oci = oci_client(&access)?;
    let mut out = Vec::new();
    for svc in selected(loaded)? {
        let local = materialize(loaded, &svc, Some(&oci)).await?;
        let rendered = render_service(&svc, &local, false, None)?;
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

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeployAllReport {
    pub deployed: Vec<DeployReport>,
    /// Services removed because the kit no longer selects them.
    pub removed: Vec<String>,
}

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
            client.delete(refs, &DeleteOptions::default()).await?;
        }
        let applied = client.apply(h.objects.clone(), &apply).await?;
        let refs: Vec<ObjectRef> = applied.into_iter().map(|r| r.object).collect();
        let (jobs, others): (Vec<ObjectRef>, Vec<ObjectRef>) =
            refs.iter().cloned().partition(|r| r.kind == "Job");
        let mut wait = WaitOptions::with_timeout(svc.timeout);
        if let Some(c) = &opts.cancel {
            wait = wait.cancel_on(c.clone());
        }
        client.wait_ready(&others, &wait).await?;
        for job in &jobs {
            wait_hook_job(client, job, svc.timeout, opts.cancel.as_ref()).await?;
        }
        if h.delete_on_success {
            succeeded.extend(refs);
        }
        tracing::info!(service = %svc.name(), hook = %h.name, "hook done");
    }
    if !succeeded.is_empty() {
        client.delete(succeeded, &DeleteOptions::default()).await?;
    }
    Ok(())
}

/// Wait for a hook Job to complete. A Job that disappears after it was
/// created finished and was removed by `ttlSecondsAfterFinished`.
async fn wait_hook_job(
    client: &KubeClient,
    job: &ObjectRef,
    timeout: std::time::Duration,
    cancel: Option<&CancellationToken>,
) -> Result<(), ServiceError> {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut last;
    loop {
        match client.get(job).await? {
            None => return Ok(()),
            Some(obj) => {
                let value = serde_json::to_value(&obj).expect("object serializes");
                match kiti_kube::readiness(&value) {
                    kiti_kube::Readiness::Ready => return Ok(()),
                    kiti_kube::Readiness::Failed(why) => {
                        return Err(ServiceError::HookFailed {
                            hook: job.to_string(),
                            reason: why,
                        });
                    }
                    kiti_kube::Readiness::Pending(why) => last = why,
                }
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(ServiceError::HookFailed {
                hook: job.to_string(),
                reason: format!("not complete after {}s: {last}", timeout.as_secs()),
            });
        }
        let tick = tokio::time::sleep(std::time::Duration::from_secs(1));
        match cancel {
            Some(c) => tokio::select! {
                () = tick => {}
                () = c.cancelled() => return Err(ServiceError::Cancelled),
            },
            None => tick.await,
        }
    }
}

/// Create `name` if missing. Never re-applied when it exists: an apply
/// without the set's labels would drop them (server-side apply ownership).
async fn ensure_namespace(client: &KubeClient, name: &str) -> Result<(), ServiceError> {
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

/// Deploy every selected service in dependency order (hooks included),
/// apply each extension's objects once the services it needs are ready,
/// then remove extension objects and services the kit no longer has.
/// A dry run skips extension objects (their CRDs may not exist yet).
pub async fn deploy(
    loaded: &LoadedKit,
    kubeconfig: &Path,
    dry_run: bool,
    cancel: Option<CancellationToken>,
) -> Result<DeployAllReport, ServiceError> {
    let client = KubeClient::from_kubeconfig_file(kubeconfig, None).await?;
    let version = client.server_version().await?.git_version;
    let opts = DeployOptions { dry_run, cancel };
    let services = selected(loaded)?;
    let namespace_of = |name: &str| {
        services
            .iter()
            .find(|s| s.name() == name)
            .map_or_else(String::new, |s| s.namespace.clone())
    };
    let sets = kiti_extensions::object_sets(&loaded.kit.spec.extensions, namespace_of);
    let mut ready = BTreeSet::new();
    let mut deployed = Vec::new();
    for svc in &services {
        let local = materialize(loaded, svc, None).await?;
        let upgrade = is_installed(&client, svc.name()).await?;
        let RenderedService { objects, pre, post } =
            render_service(svc, &local, upgrade, Some(version.clone()))?;
        run_hooks(&client, svc, &pre, &opts).await?;
        deployed.push(deploy_service(&client, svc, objects, &opts).await?);
        run_hooks(&client, svc, &post, &opts).await?;
        ready.insert(svc.name());
        if dry_run {
            continue;
        }
        // Each set once, right after the last service it needs.
        for set in &sets {
            if set.after.contains(&svc.name()) && set.after.iter().all(|a| ready.contains(a)) {
                let ns = namespace_of(set.after[0]);
                deployed.push(extensions::apply_set(&client, set, &ns, &opts).await?);
            }
        }
    }
    let mut removed = Vec::new();
    if !dry_run {
        let keep: Vec<&str> = sets.iter().map(|s| s.name).collect();
        removed.extend(extensions::prune_sets(&client, &keep).await?);
        let keep: BTreeSet<&str> = services.iter().map(ResolvedService::name).collect();
        for name in catalog_names(loaded)? {
            if !keep.contains(name.as_str()) && remove_service(&client, &name).await? > 0 {
                removed.push(name);
            }
        }
    }
    Ok(DeployAllReport { deployed, removed })
}

/// Uninstall one service. Returns the number of objects deleted.
pub async fn remove(kubeconfig: &Path, name: &str) -> Result<usize, ServiceError> {
    let client = KubeClient::from_kubeconfig_file(kubeconfig, None).await?;
    remove_service(&client, name).await
}

// SPDX-License-Identifier: Apache-2.0
//! Turning a service's chart or manifests into Kubernetes objects.

use std::path::Path;

use kiti_helm::{Chart, ReleaseOptions};
use kiti_kube::{DynamicObject, parse_manifests};

use crate::{ResolvedService, ServiceError};

/// A chart hook: objects applied before or after the main set.
#[derive(Clone, Debug)]
pub struct HookStep {
    pub name: String,
    pub weight: i64,
    pub objects: Vec<DynamicObject>,
    /// Delete the hook's objects once they succeeded.
    pub delete_on_success: bool,
    /// Delete the hook's objects when it failed.
    pub delete_on_failure: bool,
    /// Delete leftovers of an earlier run before applying (Helm's default).
    pub delete_before: bool,
}

/// A service ready to apply.
#[derive(Clone, Debug, Default)]
pub struct RenderedService {
    /// CRDs and regular objects, in install order.
    pub objects: Vec<DynamicObject>,
    /// Hooks to run before `objects`, by weight.
    pub pre: Vec<HookStep>,
    /// Hooks to run after `objects` are ready, by weight.
    pub post: Vec<HookStep>,
}

impl RenderedService {
    /// Every object: hooks and the main set.
    pub fn all_objects(&self) -> impl Iterator<Item = &DynamicObject> {
        self.pre
            .iter()
            .chain(&self.post)
            .flat_map(|h| &h.objects)
            .chain(&self.objects)
    }
}

/// What a render may know about the target cluster.
#[derive(Clone, Default)]
pub struct RenderOptions {
    /// Select upgrade hooks instead of install hooks.
    pub upgrade: bool,
    /// `.Release.Revision`; 0 stands for 1, the first.
    pub revision: i64,
    /// The cluster's version (`v1.34.1`), when known.
    pub kube_version: Option<String>,
    /// The cluster's API versions (`apps/v1`, `apps/v1/Deployment`),
    /// added to the defaults of `.Capabilities.APIVersions`.
    pub api_versions: Vec<String>,
    /// Helm's `lookup`, backed by the cluster; without it `lookup`
    /// returns an empty map (as `helm template` does).
    pub lookup: Option<kiti_helm::LookupFn>,
    /// Template context of local `.j2` manifests ([`crate::resolve_in`]).
    pub context: serde_json::Map<String, serde_json::Value>,
}

impl std::fmt::Debug for RenderOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderOptions")
            .field("upgrade", &self.upgrade)
            .field("revision", &self.revision)
            .field("kube_version", &self.kube_version)
            .field("api_versions", &self.api_versions.len())
            .field("lookup", &self.lookup.is_some())
            .field("context", &self.context.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// Render `svc` from the chart or manifests at `local` with `values`
/// (the service's values, secrets resolved or replaced by placeholders).
pub fn render_service(
    svc: &ResolvedService,
    local: &Path,
    values: serde_json::Value,
    ro: RenderOptions,
) -> Result<RenderedService, ServiceError> {
    let upgrade = ro.upgrade;
    if let Some(m) = &svc.entry.manifests {
        // Only a local `path` may be a template; downloads are used as
        // pinned.
        let text = if m
            .path
            .as_ref()
            .is_some_and(|p| p.extension().is_some_and(|e| e == "j2"))
        {
            let mut ctx = ro.context.clone();
            ctx.insert("service".into(), svc.name().into());
            ctx.insert("namespace".into(), svc.namespace.as_str().into());
            crate::resolve::template_file(local, &ctx)?
        } else {
            std::fs::read_to_string(local).map_err(|source| ServiceError::Io {
                path: local.to_owned(),
                source,
            })?
        };
        let mut objects = parse_manifests(&text, &local.display().to_string())?;
        crate::patch::apply_patches(svc.name(), &svc.entry.patches, &mut objects)?;
        return Ok(RenderedService {
            objects,
            ..RenderedService::default()
        });
    }
    let chart = Chart::load(local)?;
    let mut opts = ReleaseOptions::new(svc.name(), &svc.namespace);
    opts.values = values;
    opts.include_crds = true;
    opts.is_upgrade = upgrade;
    opts.revision = ro.revision.max(1);
    opts.kube_version = ro.kube_version;
    opts.api_versions = ro.api_versions;
    opts.lookup = ro.lookup;
    let r = kiti_helm::render(&chart, &opts)?;
    let mut objects = Vec::new();
    // Helm ends every manifest with a newline (the split trims it), which
    // a final block scalar keeps (e.g. `config: |` as the last key).
    let parse = |content: &str, source: &str| parse_manifests(&format!("{content}\n"), source);
    for m in &r.crds {
        // Helm installs what is in `crds/` and never deletes it.
        for mut o in parse(&m.content, &m.source)? {
            let annotations = o.metadata.annotations.get_or_insert_default();
            annotations.insert(kiti_kube::RESOURCE_POLICY.into(), "keep".into());
            objects.push(o);
        }
    }
    for m in &r.manifests {
        objects.extend(parse(&m.content, &m.source)?);
    }
    let (want_pre, want_post) = if upgrade {
        ("pre-upgrade", "post-upgrade")
    } else {
        ("pre-install", "post-install")
    };
    let mut pre = Vec::new();
    let mut post = Vec::new();
    for h in r.hooks {
        let has = |e: &str| h.events.iter().any(|x| x == e);
        // A hook may belong to several phases (Helm runs it in each);
        // test, delete and rollback hooks are not run.
        let (in_pre, in_post) = (has(want_pre), has(want_post));
        if !in_pre && !in_post {
            continue;
        }
        let step = HookStep {
            name: h.name.clone(),
            weight: h.weight,
            objects: parse(&h.content, &h.source)?,
            delete_on_success: h.delete_policies.iter().any(|p| p == "hook-succeeded"),
            delete_on_failure: h.delete_policies.iter().any(|p| p == "hook-failed"),
            delete_before: h.delete_policies.is_empty()
                || h.delete_policies
                    .iter()
                    .any(|p| p == "before-hook-creation"),
        };
        if in_pre && in_post {
            pre.push(step.clone());
        }
        if in_post {
            post.push(step);
        } else {
            pre.push(step);
        }
    }
    pre.sort_by_key(|h| h.weight);
    post.sort_by_key(|h| h.weight);
    crate::patch::apply_patches(svc.name(), &svc.entry.patches, &mut objects)?;
    Ok(RenderedService { objects, pre, post })
}

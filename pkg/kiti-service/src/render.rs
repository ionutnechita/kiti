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

/// Render `svc` from the chart or manifests at `local`. `upgrade` selects
/// upgrade hooks instead of install hooks; `kube_version` is the target
/// cluster's (`v1.34.1`), when known.
pub fn render_service(
    svc: &ResolvedService,
    local: &Path,
    upgrade: bool,
    kube_version: Option<String>,
) -> Result<RenderedService, ServiceError> {
    if svc.entry.manifests.is_some() {
        let text = std::fs::read_to_string(local).map_err(|source| ServiceError::Io {
            path: local.to_owned(),
            source,
        })?;
        return Ok(RenderedService {
            objects: parse_manifests(&text, &local.display().to_string())?,
            ..RenderedService::default()
        });
    }
    let chart = Chart::load(local)?;
    let mut opts = ReleaseOptions::new(svc.name(), &svc.namespace);
    opts.values = svc.values.clone();
    opts.include_crds = true;
    opts.is_upgrade = upgrade;
    opts.kube_version = kube_version;
    let r = kiti_helm::render(&chart, &opts)?;
    let mut objects = Vec::new();
    for m in r.crds.iter().chain(&r.manifests) {
        objects.extend(parse_manifests(&m.content, &m.source)?);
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
            objects: parse_manifests(&h.content, &h.source)?,
            delete_on_success: h.delete_policies.iter().any(|p| p == "hook-succeeded"),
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
    Ok(RenderedService { objects, pre, post })
}

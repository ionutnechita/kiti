// SPDX-License-Identifier: Apache-2.0
//! Server-side apply of object batches.

use std::{collections::BTreeSet, time::Duration};

use kube::api::{DynamicObject, Patch, PatchParams, ValidationDirective};

use crate::{
    KubeClient, KubeError, ObjectRef, ResolvedKind, WaitOptions,
    error::is_not_found,
    manifest::{set_labels, sort_for_apply},
};

/// Field manager used for server-side apply unless overridden.
pub const FIELD_MANAGER: &str = "kiti";

/// Options for [`KubeClient::apply`].
#[derive(Debug, Clone)]
pub struct ApplyOptions {
    /// Server-side apply field manager (default `kiti`).
    pub field_manager: String,
    /// Take ownership of fields managed by others instead of failing with a
    /// conflict (default `true`: kiti is the source of truth for what it applies).
    pub force_conflicts: bool,
    /// Server-side dry run: nothing is persisted.
    pub dry_run: bool,
    /// Namespace for namespaced objects without one (default: the client's).
    pub default_namespace: Option<String>,
    /// How long to wait for CRDs of the batch to become `Established`.
    pub crd_wait: WaitOptions,
    /// Refuse objects with fields their schema does not know (or duplicate
    /// fields, or a `metadata.namespace` on a cluster-scoped kind) instead
    /// of dropping them: for objects kiti renders itself,
    /// where a dropped field is a kiti bug (default `false`: charts may
    /// carry stray fields the API server has always ignored).
    pub strict: bool,
}

impl Default for ApplyOptions {
    fn default() -> Self {
        Self {
            field_manager: FIELD_MANAGER.into(),
            force_conflicts: true,
            dry_run: false,
            default_namespace: None,
            crd_wait: WaitOptions::with_timeout(Duration::from_mins(1)),
            strict: false,
        }
    }
}

/// What applying one object did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyAction {
    /// The object did not exist before.
    Created,
    /// The object existed and changed.
    Configured,
    /// The object existed and nothing changed.
    Unchanged,
    /// Dry run only: the object depends on something the dry run did not
    /// create (a CRD or Namespace of the same batch), so it was not checked.
    DryRunSkipped(String),
}

/// Result of applying one object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyResult {
    /// The object, with its namespace after defaulting.
    pub object: ObjectRef,
    /// What happened.
    pub action: ApplyAction,
}

/// `(group, kind)` of the custom resources a CRD object defines.
fn crd_provides(obj: &DynamicObject) -> Option<(String, String)> {
    let spec = &obj.data["spec"];
    Some((
        spec["group"].as_str()?.to_owned(),
        spec["names"]["kind"].as_str()?.to_owned(),
    ))
}

/// Strips fields that change on every write, and `status`, which controllers
/// write at any time, so results can be compared.
fn comparable(obj: &DynamicObject) -> serde_json::Value {
    let mut v = serde_json::to_value(obj).unwrap_or_default();
    if let Some(meta) = v
        .get_mut("metadata")
        .and_then(serde_json::Value::as_object_mut)
    {
        meta.remove("managedFields");
        meta.remove("resourceVersion");
    }
    if let Some(top) = v.as_object_mut() {
        top.remove("status");
    }
    v
}

pub(crate) fn judge(
    before: Option<&DynamicObject>,
    after: &DynamicObject,
    dry_run: bool,
) -> ApplyAction {
    let Some(before) = before else {
        return ApplyAction::Created;
    };
    // A real apply that only rewrote `managedFields` (another manager, such
    // as cert-manager's CA injector, applied after kiti: the API server
    // re-sorts the entries and stores them) bumps the resourceVersion with
    // the content unchanged.
    let same = (!dry_run && before.metadata.resource_version == after.metadata.resource_version)
        || comparable(before) == comparable(after);
    if same {
        ApplyAction::Unchanged
    } else {
        ApplyAction::Configured
    }
}

impl KubeClient {
    /// Server-side applies `objects` (labelled `app.kubernetes.io/managed-by: kiti`).
    ///
    /// Order: Namespaces, then CRDs, then other cluster-scoped kinds, then
    /// namespaced kinds (stable within each tier). When the batch contains
    /// CRDs they are waited for until `Established` and discovery is
    /// refreshed, so custom resources of those CRDs can be in the same batch.
    pub async fn apply(
        &self,
        objects: Vec<DynamicObject>,
        opts: &ApplyOptions,
    ) -> Result<Vec<ApplyResult>, KubeError> {
        let mut results = Vec::new();
        self.apply_into(objects, None, opts, &mut results).await?;
        Ok(results)
    }

    /// Applies `objects`, pushing each result into `results` as it happens so
    /// callers keep the partial outcome when a later object fails.
    pub(crate) async fn apply_into(
        &self,
        mut objects: Vec<DynamicObject>,
        inventory: Option<&str>,
        opts: &ApplyOptions,
        results: &mut Vec<ApplyResult>,
    ) -> Result<(), KubeError> {
        let mut first = Vec::new();
        let mut rest = Vec::new();
        let mut batch_crds = BTreeSet::new();
        let mut batch_namespaces = BTreeSet::new();
        for mut obj in objects.drain(..) {
            set_labels(&mut obj, inventory);
            let r = ObjectRef::from_object(&obj)?;
            if r.is_crd() {
                if let Some(p) = crd_provides(&obj) {
                    batch_crds.insert(p);
                }
                first.push((r, obj));
            } else if r.is_namespace() {
                batch_namespaces.insert(r.name.clone());
                first.push((r, obj));
            } else {
                rest.push((r, obj));
            }
        }
        // Namespaces before CRDs; both are cluster-scoped.
        sort_for_apply(&mut first, |(r, _)| (r, false));

        let mut crd_names = Vec::new();
        for (r, obj) in first {
            let kind = self.resolve(&r.gvk()).await?;
            if r.is_crd() {
                crd_names.push(r.name.clone());
            }
            results.push(self.apply_one(obj, &kind, opts).await?);
        }
        if !crd_names.is_empty() && !opts.dry_run {
            let names: Vec<&str> = crd_names.iter().map(String::as_str).collect();
            self.wait_crds_established(&names, &opts.crd_wait).await?;
            self.refresh_discovery().await?;
        }

        let mut resolved = Vec::with_capacity(rest.len());
        for (r, obj) in rest {
            let from_batch = batch_crds.contains(&(r.group.clone(), r.kind.clone()));
            match self.resolve_settling(&r, from_batch && !opts.dry_run).await {
                Ok(kind) => resolved.push((r, obj, kind)),
                Err(KubeError::UnknownKind { .. }) if from_batch && opts.dry_run => {
                    results.push(ApplyResult {
                        object: r,
                        action: ApplyAction::DryRunSkipped(
                            "its CRD is part of the batch and was not created".into(),
                        ),
                    });
                }
                Err(e) => return Err(e),
            }
        }
        sort_for_apply(&mut resolved, |(r, _, k)| (r, k.namespaced()));
        for (r, obj, kind) in resolved {
            match self.apply_one(obj, &kind, opts).await {
                Ok(res) => results.push(res),
                Err(KubeError::Api { source, .. })
                    if opts.dry_run
                        && is_not_found(&source)
                        && r.namespace
                            .as_ref()
                            .is_some_and(|ns| batch_namespaces.contains(ns)) =>
                {
                    results.push(ApplyResult {
                        object: r,
                        action: ApplyAction::DryRunSkipped(
                            "its Namespace is part of the batch and was not created".into(),
                        ),
                    });
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Resolves a kind; for kinds of a freshly established CRD, retries for a
    /// few seconds while the API server's discovery catches up.
    async fn resolve_settling(
        &self,
        r: &ObjectRef,
        settle: bool,
    ) -> Result<ResolvedKind, KubeError> {
        let attempts = if settle { 10 } else { 1 };
        let mut last = None;
        for attempt in 0..attempts {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            match self.resolve(&r.gvk()).await {
                Ok(k) => return Ok(k),
                Err(e @ KubeError::UnknownKind { .. }) => last = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last.expect("at least one attempt"))
    }

    async fn apply_one(
        &self,
        mut obj: DynamicObject,
        kind: &ResolvedKind,
        opts: &ApplyOptions,
    ) -> Result<ApplyResult, KubeError> {
        let mut r = ObjectRef::from_object(&obj)?;
        if kind.namespaced() {
            if obj.metadata.namespace.as_deref().is_none_or(str::is_empty) {
                let ns = opts
                    .default_namespace
                    .clone()
                    .unwrap_or_else(|| self.default_namespace().to_owned());
                obj.metadata.namespace = Some(ns);
            }
            r.namespace.clone_from(&obj.metadata.namespace);
        } else if obj.metadata.namespace.is_some() && !opts.strict {
            // Like Helm and kubectl: charts set it on cluster-scoped kinds
            // (Akri's ClusterRoleBindings); it means nothing there.
            tracing::debug!(object = %r, "ignoring metadata.namespace of a cluster-scoped object");
            obj.metadata.namespace = None;
            r.namespace = None;
        } else if obj.metadata.namespace.is_some() {
            return Err(KubeError::InvalidObject {
                object: r.to_string(),
                reason: format!(
                    "{} is cluster-scoped and must not set metadata.namespace",
                    r.kind
                ),
            });
        }
        let api = self.api_for(kind, r.namespace.as_deref());
        let before = api
            .get_opt(&r.name)
            .await
            .map_err(|e| KubeError::api("get", &r, e))?;
        let params = PatchParams {
            dry_run: opts.dry_run,
            force: opts.force_conflicts,
            field_manager: Some(opts.field_manager.clone()),
            field_validation: opts.strict.then_some(ValidationDirective::Strict),
        };
        let after = api
            .patch(&r.name, &params, &Patch::Apply(&obj))
            .await
            .map_err(|e| KubeError::api("apply", &r, e))?;
        let action = judge(before.as_ref(), &after, opts.dry_run);
        tracing::debug!(object = %r, ?action, dry_run = opts.dry_run, "applied");
        Ok(ApplyResult { object: r, action })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(rv: &str, replicas: i64) -> DynamicObject {
        serde_json::from_value(serde_json::json!({
            "apiVersion": "apps/v1", "kind": "Deployment",
            "metadata": {"name": "web", "namespace": "demo", "resourceVersion": rv,
                "managedFields": [{"manager": "kiti", "time": format!("2026-01-01T00:00:0{rv}Z")}]},
            "spec": {"replicas": replicas},
        }))
        .unwrap()
    }

    #[test]
    fn judges_by_resource_version_and_content() {
        assert_eq!(judge(None, &obj("1", 1), false), ApplyAction::Created);
        assert_eq!(
            judge(Some(&obj("1", 1)), &obj("1", 1), false),
            ApplyAction::Unchanged
        );
        assert_eq!(
            judge(Some(&obj("1", 1)), &obj("2", 2), false),
            ApplyAction::Configured
        );
        // Only managedFields were rewritten: the content is the same.
        assert_eq!(
            judge(Some(&obj("1", 1)), &obj("2", 1), false),
            ApplyAction::Unchanged
        );
    }

    #[test]
    fn a_status_written_in_between_is_not_a_change() {
        let with_status = |rv: &str, replicas, ready: i64| {
            let mut o = obj(rv, replicas);
            o.data["status"] = serde_json::json!({"readyReplicas": ready});
            o
        };
        let before = with_status("1", 1, 0);
        assert_eq!(
            judge(Some(&before), &with_status("2", 1, 1), false),
            ApplyAction::Unchanged
        );
        assert_eq!(
            judge(Some(&before), &with_status("2", 2, 1), false),
            ApplyAction::Configured
        );
    }

    #[test]
    fn dry_run_judges_by_content() {
        // Dry-run responses may carry a different resourceVersion and managedFields.
        assert_eq!(
            judge(Some(&obj("1", 1)), &obj("2", 1), true),
            ApplyAction::Unchanged
        );
        assert_eq!(
            judge(Some(&obj("1", 1)), &obj("1", 3), true),
            ApplyAction::Configured
        );
    }

    #[test]
    fn crd_provides_group_and_kind() {
        let crd: DynamicObject = serde_json::from_value(serde_json::json!({
            "apiVersion": "apiextensions.k8s.io/v1", "kind": "CustomResourceDefinition",
            "metadata": {"name": "widgets.example.com"},
            "spec": {"group": "example.com", "names": {"kind": "Widget", "plural": "widgets"}},
        }))
        .unwrap();
        assert_eq!(
            crd_provides(&crd),
            Some(("example.com".into(), "Widget".into()))
        );
    }

    #[test]
    fn defaults() {
        let o = ApplyOptions::default();
        assert_eq!(o.field_manager, "kiti");
        assert!(o.force_conflicts);
        assert!(!o.dry_run);
    }
}

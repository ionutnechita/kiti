// SPDX-License-Identifier: Apache-2.0
//! `provider: plugin`: a cluster built by an external plugin executable.
//!
//! The executable (pinned by SHA-256, started fresh for every call, see
//! `doc/plugins.md`) provides `<namespace>.build` and `<namespace>.remove`.
//! Both get `{"config": <spec.cluster.config>, "nodes": [<names>]}` (no
//! names: the whole cluster) and the kit in the call's context, its
//! secrets as references. `build` answers `{"kubeconfig": "<YAML>",
//! "version"?: "v1.35.1", "outcome"?: "created"|"changed"|"unchanged"}`;
//! kiti stores the kubeconfig (0600) where every provider keeps it.
//! `remove` answers `{"removed"?: bool}`; after removing the whole cluster
//! kiti deletes the stored kubeconfig.

use std::sync::Arc;

use kiti_api::v1alpha1::PluginCluster;
use kiti_config::LoadedKit;
use kiti_core::Workspace;
use kiti_nodes::{ClusterOutcome, ClusterReport};
use kiti_plugin::{Plugin as _, PluginContext};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::ClusterError;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BuildOutput {
    kubeconfig: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    outcome: Option<Outcome>,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
enum Outcome {
    Created,
    Changed,
    Unchanged,
}

#[derive(Deserialize)]
struct RemoveOutput {
    #[serde(default = "yes")]
    removed: bool,
}

fn yes() -> bool {
    true
}

/// Call `<namespace>.<method>` with `nodes`.
async fn call(
    loaded: &LoadedKit,
    spec: &PluginCluster,
    method: &'static str,
    nodes: &[String],
) -> Result<Value, ClusterError> {
    let path = loaded.base_dir.join(&spec.path);
    let name = format!("{}.{method}", spec.namespace);
    let plugin = kiti_plugin::external::load(&path, &spec.sha256)
        .await?
        .into_iter()
        .find(|p| p.info().name == name)
        .ok_or_else(|| ClusterError::PluginMethod(name.clone()))?;
    let ctx = PluginContext {
        workspace: Workspace::new(&loaded.base_dir),
        kit: Some(Arc::new(LoadedKit {
            kit: loaded.kit.clone(),
            base_dir: loaded.base_dir.clone(),
            sources: loaded.sources.clone(),
        })),
        base_dir: loaded.base_dir.clone(),
        workflow: "cluster".into(),
        step: method.into(),
        cancel: CancellationToken::new(),
        notifier: None,
    };
    tracing::info!(plugin = %name, "calling the cluster plugin");
    plugin
        .run(&ctx, input(spec, nodes))
        .await
        .map_err(|source| ClusterError::Plugin { name, source })
}

fn input(spec: &PluginCluster, nodes: &[String]) -> Value {
    json!({"config": spec.config, "nodes": nodes})
}

/// The answer of `method`, which must look like `expected`. The error
/// never quotes the answer (it may hold a kubeconfig).
fn answer<T: serde::de::DeserializeOwned>(
    spec: &PluginCluster,
    method: &str,
    expected: &'static str,
    v: Value,
) -> Result<T, ClusterError> {
    serde_json::from_value(v).map_err(|_| ClusterError::PluginAnswer {
        name: format!("{}.{method}", spec.namespace),
        expected,
    })
}

/// `cluster build` / `join`: `only` empty for the whole cluster.
pub(crate) async fn build(
    loaded: &LoadedKit,
    spec: &PluginCluster,
    only: &[String],
) -> Result<ClusterReport, ClusterError> {
    let out: BuildOutput = answer(
        spec,
        "build",
        r#"{"kubeconfig": "<YAML>", "version"?: "<string>", "outcome"?: "created|changed|unchanged"}"#,
        call(loaded, spec, "build", only).await?,
    )?;
    let path = crate::kubeconfig_path(loaded);
    let before = std::fs::read(&path).ok();
    kiti_nodes::kubeconfig::store(&path, out.kubeconfig.as_bytes())?;
    let outcome = match out.outcome {
        Some(Outcome::Created) => ClusterOutcome::Created,
        Some(Outcome::Changed) => ClusterOutcome::Changed,
        None if before.is_none() => ClusterOutcome::Created,
        Some(Outcome::Unchanged) | None => ClusterOutcome::Unchanged,
    };
    Ok(ClusterReport {
        cluster: loaded.kit.metadata.name.clone(),
        provider: "plugin".into(),
        outcome,
        version: out.version,
        kubeconfig: Some(path),
        nodes: Vec::new(),
    })
}

/// `cluster remove`: `names` empty for the whole cluster.
pub(crate) async fn remove(
    loaded: &LoadedKit,
    spec: &PluginCluster,
    names: &[String],
) -> Result<ClusterReport, ClusterError> {
    let out: RemoveOutput = answer(
        spec,
        "remove",
        r#"{"removed"?: <bool>}"#,
        call(loaded, spec, "remove", names).await?,
    )?;
    if names.is_empty() {
        let p = crate::kubeconfig_path(loaded);
        match std::fs::remove_file(&p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(kiti_nodes::NodesError::Io { path: p, source: e }.into());
            }
            _ => {}
        }
    }
    Ok(ClusterReport {
        cluster: loaded.kit.metadata.name.clone(),
        provider: "plugin".into(),
        outcome: if out.removed {
            ClusterOutcome::Removed
        } else {
            ClusterOutcome::Unchanged
        },
        version: String::new(),
        kubeconfig: None,
        nodes: Vec::new(),
    })
}

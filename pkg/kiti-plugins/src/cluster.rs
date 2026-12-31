// SPDX-License-Identifier: Apache-2.0
//! `cluster.*` plugins.

use async_trait::async_trait;
use kiti_cluster::Options;
use kiti_nodes::UnknownHosts;
use kiti_plugin::{PluginContext, PluginError, TypedPlugin};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct BuildInput {
    /// Trust and record SSH host keys of nodes not yet in `known_hosts`.
    #[serde(default)]
    accept_new_host_keys: bool,
    /// Only download and cache the provider's artifacts and mirror its
    /// images; touch no node (like `kiti cluster build --download-only`).
    #[serde(default)]
    download_only: bool,
}

#[derive(Debug)]
pub(crate) struct Build;

#[async_trait]
impl TypedPlugin for Build {
    type Input = BuildInput;
    type Output = Value;
    const NAME: &'static str = "cluster.build";
    const DESCRIPTION: &'static str =
        "Create the kit's cluster (pulling through the Day-0 registry), or bring it to the kit.";
    // Cheap when the cluster exists, and it re-exports the kubeconfig.
    const REUSABLE: bool = false;

    async fn run(&self, ctx: &PluginContext, input: BuildInput) -> Result<Value, PluginError> {
        let kit = ctx.require_kit()?;
        if input.download_only {
            let report = kiti_cluster::fetch(kit).await.map_err(|e| {
                PluginError::fatal("downloading the cluster's artifacts").with_source(e)
            })?;
            return out(&report);
        }
        let report = kiti_cluster::build(kit, options(input.accept_new_host_keys))
            .await
            .map_err(|e| PluginError::fatal("building the cluster").with_source(e))?;
        out(&report)
    }
}

pub(crate) fn options(accept_new_host_keys: bool) -> Options {
    Options {
        unknown_hosts: if accept_new_host_keys {
            UnknownHosts::AcceptNew
        } else {
            UnknownHosts::Reject
        },
    }
}

fn out<T: serde::Serialize>(v: &T) -> Result<Value, PluginError> {
    serde_json::to_value(v).map_err(|e| PluginError::fatal(format!("output: {e}")))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct JoinInput {
    /// Nodes to install and join, as named in `spec.nodes`.
    nodes: Vec<String>,
    /// Trust and record SSH host keys of nodes not yet in `known_hosts`.
    #[serde(default)]
    accept_new_host_keys: bool,
}

#[derive(Debug)]
pub(crate) struct Join;

#[async_trait]
impl TypedPlugin for Join {
    type Input = JoinInput;
    type Output = Value;
    const NAME: &'static str = "cluster.join";
    const DESCRIPTION: &'static str = "Install and join the named nodes of the kit.";
    const REUSABLE: bool = false;

    async fn run(&self, ctx: &PluginContext, i: JoinInput) -> Result<Value, PluginError> {
        let kit = ctx.require_kit()?;
        if i.nodes.is_empty() {
            return Err(PluginError::fatal("`nodes` must name at least one node"));
        }
        let report = kiti_cluster::join(kit, &i.nodes, options(i.accept_new_host_keys))
            .await
            .map_err(|e| PluginError::fatal("joining nodes").with_source(e))?;
        out(&report)
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RemoveInput {
    /// Nodes to drain, delete and clean up; empty: the whole cluster.
    #[serde(default)]
    nodes: Vec<String>,
    /// Trust and record SSH host keys of nodes not yet in `known_hosts`.
    #[serde(default)]
    accept_new_host_keys: bool,
}

#[derive(Debug)]
pub(crate) struct Remove;

#[async_trait]
impl TypedPlugin for Remove {
    type Input = RemoveInput;
    type Output = Value;
    const NAME: &'static str = "cluster.remove";
    const DESCRIPTION: &'static str =
        "Delete the kit's cluster (an `existing` one is only forgotten), or only the named nodes.";
    const REUSABLE: bool = false;

    async fn run(&self, ctx: &PluginContext, i: RemoveInput) -> Result<Value, PluginError> {
        let kit = ctx.require_kit()?;
        let report = kiti_cluster::remove(kit, &i.nodes, options(i.accept_new_host_keys))
            .await
            .map_err(|e| PluginError::fatal("removing the cluster").with_source(e))?;
        out(&report)
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct KubeconfigInput {
    /// Write the cluster's admin kubeconfig here (relative to the
    /// workspace root; replaced, mode 0600), its cluster, user and context
    /// named `kiti-<kit>`. Without it only the location is returned.
    #[serde(default)]
    export: Option<std::path::PathBuf>,
}

/// Output of `cluster.kubeconfig`.
#[derive(Debug, serde::Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct KubeconfigOutput {
    /// The exported file, or where kiti reads the cluster from.
    kubeconfig: String,
    /// Context in it, when there is one.
    context: Option<String>,
    exported: bool,
}

#[derive(Debug)]
pub(crate) struct Kubeconfig;

#[async_trait]
impl TypedPlugin for Kubeconfig {
    type Input = KubeconfigInput;
    type Output = KubeconfigOutput;
    const NAME: &'static str = "cluster.kubeconfig";
    const DESCRIPTION: &'static str =
        "Export the cluster's admin kubeconfig, or report where it is.";
    const REUSABLE: bool = false;

    async fn run(
        &self,
        ctx: &PluginContext,
        i: KubeconfigInput,
    ) -> Result<KubeconfigOutput, PluginError> {
        let kit = ctx.require_kit()?;
        let Some(dst) = i.export else {
            let access = kiti_service::ClusterAccess::for_kit(kit);
            return Ok(KubeconfigOutput {
                kubeconfig: access.describe(),
                context: access.context().map(str::to_owned),
                exported: false,
            });
        };
        let dst = if dst.is_absolute() {
            dst
        } else {
            ctx.workspace.root().join(dst)
        };
        let fail = |e: &dyn std::fmt::Display| {
            PluginError::fatal(format!("exporting the kubeconfig: {e}"))
        };
        let doc = kiti_cluster::kubeconfig_for_export(kit).map_err(|e| fail(&e))?;
        kiti_cluster::kubeconfig::export(&dst, &doc).map_err(|e| fail(&e))?;
        Ok(KubeconfigOutput {
            kubeconfig: dst.display().to_string(),
            context: Some(kiti_cluster::kubeconfig::entry_name(&kit.kit.metadata.name)),
            exported: true,
        })
    }
}

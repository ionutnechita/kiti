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
        let opts = Options {
            unknown_hosts: if input.accept_new_host_keys {
                UnknownHosts::AcceptNew
            } else {
                UnknownHosts::Reject
            },
        };
        let report = kiti_cluster::build(kit, opts)
            .await
            .map_err(|e| PluginError::fatal("building the cluster").with_source(e))?;
        serde_json::to_value(report).map_err(|e| PluginError::fatal(format!("output: {e}")))
    }
}

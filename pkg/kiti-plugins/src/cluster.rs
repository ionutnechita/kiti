// SPDX-License-Identifier: Apache-2.0
//! `cluster.*` plugins.

use async_trait::async_trait;
use kiti_kind::{BuildReport, Kind};
use kiti_plugin::{PluginContext, PluginError, TypedPlugin};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BuildInput {}

#[derive(Debug)]
pub(crate) struct Build;

#[async_trait]
impl TypedPlugin for Build {
    type Input = BuildInput;
    type Output = Value;
    const NAME: &'static str = "cluster.build";
    const DESCRIPTION: &'static str =
        "Create the kit's cluster (pulling through the Day-0 registry), or verify it.";
    // Cheap when the cluster exists, and it re-exports the kubeconfig.
    const REUSABLE: bool = false;

    async fn run(&self, ctx: &PluginContext, _: BuildInput) -> Result<Value, PluginError> {
        let kit = ctx.require_kit()?;
        let kind = Kind::for_kit(kit).map_err(|e| PluginError::fatal("cluster").with_source(e))?;
        let access = kiti_day0::registry_access(kit)
            .map_err(|e| PluginError::fatal("registry").with_source(e))?;
        let report: BuildReport = kind
            .build(&access)
            .await
            .map_err(|e| PluginError::fatal("building the cluster").with_source(e))?;
        serde_json::to_value(report).map_err(|e| PluginError::fatal(format!("output: {e}")))
    }
}

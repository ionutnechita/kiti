// SPDX-License-Identifier: Apache-2.0
//! `os.*` plugins.

use async_trait::async_trait;
use kiti_plugin::{PluginContext, PluginError, TypedPlugin};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ProvisionInput {
    /// Nodes to provision, as named in `spec.nodes`; default: all.
    #[serde(default)]
    nodes: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct Provision;

#[async_trait]
impl TypedPlugin for Provision {
    type Input = ProvisionInput;
    type Output = Value;
    const NAME: &'static str = "os.provision";
    const DESCRIPTION: &'static str =
        "Install `spec.os.image` on the kit's bare-metal nodes; provisioned nodes are left alone.";
    // Cheap for provisioned nodes, and it checks they still answer SSH.
    const REUSABLE: bool = false;

    async fn run(&self, ctx: &PluginContext, input: ProvisionInput) -> Result<Value, PluginError> {
        let kit = ctx.require_kit()?;
        let report = Box::pin(kiti_os::provision(kit, &input.nodes))
            .await
            .map_err(|e| PluginError::fatal("provisioning the nodes").with_source(e))?;
        serde_json::to_value(report).map_err(|e| PluginError::fatal(format!("output: {e}")))
    }
}

#[derive(Debug)]
pub(crate) struct Deprovision;

#[async_trait]
impl TypedPlugin for Deprovision {
    type Input = ProvisionInput;
    type Output = Value;
    const NAME: &'static str = "os.deprovision";
    const DESCRIPTION: &'static str =
        "Undeploy the kit's bare-metal nodes (no disk wipe) and forget them.";
    const REUSABLE: bool = false;

    async fn run(&self, ctx: &PluginContext, input: ProvisionInput) -> Result<Value, PluginError> {
        let kit = ctx.require_kit()?;
        let report = Box::pin(kiti_os::deprovision(kit, &input.nodes))
            .await
            .map_err(|e| PluginError::fatal("deprovisioning the nodes").with_source(e))?;
        serde_json::to_value(report).map_err(|e| PluginError::fatal(format!("output: {e}")))
    }
}

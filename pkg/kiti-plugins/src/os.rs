// SPDX-License-Identifier: Apache-2.0
//! `os.*` plugins.

use std::sync::Arc;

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

/// Requests for nodes without a BMC go to the person running the workflow.
fn os_options(ctx: &PluginContext) -> kiti_os::OsOptions {
    let ctx = ctx.clone();
    kiti_os::OsOptions {
        operator: Some(Arc::new(move |r: &kiti_os::ManualRequest| {
            ctx.notify(&format!("ACTION REQUIRED: {}", r.message()));
        })),
    }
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
        let report = Box::pin(kiti_os::provision_with(kit, &input.nodes, &os_options(ctx)))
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
        let report = Box::pin(kiti_os::deprovision_with(
            kit,
            &input.nodes,
            &os_options(ctx),
        ))
        .await
        .map_err(|e| PluginError::fatal("deprovisioning the nodes").with_source(e))?;
        serde_json::to_value(report).map_err(|e| PluginError::fatal(format!("output: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[test]
    fn manual_requests_become_notices() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let ctx = PluginContext {
            workspace: kiti_core::Workspace::new("/w"),
            kit: None,
            base_dir: "/w".into(),
            workflow: "wf".into(),
            step: "provision".into(),
            cancel: tokio_util::sync::CancellationToken::new(),
            notifier: Some(Arc::new(move |m: &str| {
                sink.lock().unwrap().push(m.to_owned());
            })),
        };
        let op = os_options(&ctx).operator.expect("operator");
        op(&kiti_os::ManualRequest {
            node: "bm-1".into(),
            step: kiti_os::ManualStep::PowerOnNetworkBoot,
        });
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert!(
            seen[0].starts_with("ACTION REQUIRED: power on `bm-1`"),
            "{seen:?}"
        );
    }
}

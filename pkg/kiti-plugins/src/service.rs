// SPDX-License-Identifier: Apache-2.0
//! `service.*` plugins.

use async_trait::async_trait;
use kiti_plugin::{PluginContext, PluginError, TypedPlugin};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NoInput {}

fn out<T: serde::Serialize>(v: &T) -> Result<Value, PluginError> {
    serde_json::to_value(v).map_err(|e| PluginError::fatal(format!("output: {e}")))
}

#[derive(Debug)]
pub(crate) struct Build;

#[async_trait]
impl TypedPlugin for Build {
    type Input = NoInput;
    type Output = Value;
    const NAME: &'static str = "service.build";
    const DESCRIPTION: &'static str =
        "Fetch the kit's service charts and mirror their images into the Day-0 registry.";

    async fn run(&self, ctx: &PluginContext, _: NoInput) -> Result<Value, PluginError> {
        let kit = ctx.require_kit()?;
        let r = kiti_service::build(kit)
            .await
            .map_err(|e| PluginError::retryable("building services").with_source(e))?;
        out(&r)
    }
}

#[derive(Debug)]
pub(crate) struct Deploy;

#[async_trait]
impl TypedPlugin for Deploy {
    type Input = NoInput;
    type Output = Value;
    const NAME: &'static str = "service.deploy";
    const DESCRIPTION: &'static str =
        "Install or upgrade the kit's services and wait until they are ready.";
    // The cluster may have drifted; deploying is idempotent.
    const REUSABLE: bool = false;

    async fn run(&self, ctx: &PluginContext, _: NoInput) -> Result<Value, PluginError> {
        let kit = ctx.require_kit()?;
        let kc = kiti_service::kubeconfig_path(kit);
        let r = kiti_service::deploy(kit, &kc, false, Some(ctx.cancel.clone()))
            .await
            .map_err(|e| PluginError::fatal("deploying services").with_source(e))?;
        out(&r)
    }
}

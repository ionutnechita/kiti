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
        let r = kiti_service::deploy(kit, false, Some(ctx.cancel.clone()))
            .await
            .map_err(|e| PluginError::fatal("deploying services").with_source(e))?;
        out(&r)
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveInput {
    /// Service name.
    name: String,
}

#[derive(Debug)]
pub(crate) struct Remove;

#[async_trait]
impl TypedPlugin for Remove {
    type Input = RemoveInput;
    type Output = Value;
    const NAME: &'static str = "service.remove";
    const DESCRIPTION: &'static str =
        "Uninstall one service (its executor `remove` spec first, then its objects).";
    const REUSABLE: bool = false;

    async fn run(&self, ctx: &PluginContext, i: RemoveInput) -> Result<Value, PluginError> {
        let kit = ctx.require_kit()?;
        let n = kiti_service::remove(kit, &i.name)
            .await
            .map_err(|e| PluginError::fatal("removing the service").with_source(e))?;
        Ok(serde_json::json!({"service": i.name, "deleted": n}))
    }
}

#[derive(Debug)]
pub(crate) struct List;

#[async_trait]
impl TypedPlugin for List {
    type Input = NoInput;
    type Output = Value;
    const NAME: &'static str = "service.list";
    const DESCRIPTION: &'static str =
        "Catalog services, what the kit selects, and what the cluster has installed.";
    const REUSABLE: bool = false;

    async fn run(&self, ctx: &PluginContext, _: NoInput) -> Result<Value, PluginError> {
        let kit = ctx.require_kit()?;
        let r = kiti_service::list(kit)
            .await
            .map_err(|e| PluginError::retryable("listing services").with_source(e))?;
        out(&r)
    }
}

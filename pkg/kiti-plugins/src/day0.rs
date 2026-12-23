// SPDX-License-Identifier: Apache-2.0
//! `day0.*` plugins.

use async_trait::async_trait;
use kiti_day0::{InitOptions, InitReport};
use kiti_plugin::{PluginContext, PluginError, TypedPlugin};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct InitInput {}

#[derive(Debug)]
pub(crate) struct Init;

#[async_trait]
impl TypedPlugin for Init {
    type Input = InitInput;
    type Output = Value;
    const NAME: &'static str = "day0.init";
    const DESCRIPTION: &'static str =
        "Prepare the Day-0 host: workspace state, PKI and the local registry (verified).";
    // Always re-checks that the registry is up.
    const REUSABLE: bool = false;

    async fn run(&self, ctx: &PluginContext, _: InitInput) -> Result<Value, PluginError> {
        let kit = ctx.require_kit()?;
        let report: InitReport = kiti_day0::init(kit, &InitOptions::default())
            .await
            .map_err(|e| PluginError::fatal("Day-0 initialisation failed").with_source(e))?;
        serde_json::to_value(report).map_err(|e| PluginError::fatal(format!("output: {e}")))
    }
}

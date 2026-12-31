// SPDX-License-Identifier: Apache-2.0
//! `executor.run`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use kiti_executor::{ImageExporter, RunOptions, Runner};
use kiti_plugin::{PluginContext, PluginError, TypedPlugin};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::inventory::{UnknownHosts, connect};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RunInput {
    /// Executor spec file, relative to the workflow.
    spec: PathBuf,
    /// Available to the spec's templates as `vars`.
    #[serde(default)]
    vars: BTreeMap<String, Value>,
    /// Record unknown host keys instead of rejecting them.
    #[serde(default)]
    accept_new_host_keys: bool,
}

#[derive(Debug)]
pub(crate) struct Run;

#[async_trait]
impl TypedPlugin for Run {
    type Input = RunInput;
    type Output = Value;
    const NAME: &'static str = "executor.run";
    const DESCRIPTION: &'static str = "Run an executor spec on the kit's Day-0 host and nodes.";
    // The spec, the files it copies and the kit's hosts may have changed.
    const REUSABLE: bool = false;

    async fn run(&self, ctx: &PluginContext, i: RunInput) -> Result<Value, PluginError> {
        let kit = ctx.require_kit()?;
        let (spec, spec_dir) = kiti_executor::load_spec(&ctx.resolve(&i.spec))
            .map_err(|e| PluginError::fatal("executor spec").with_source(e))?;
        let unknown = if i.accept_new_host_keys {
            UnknownHosts::AcceptNew
        } else {
            UnknownHosts::Reject
        };
        let inventory = connect(kit, unknown, false)
            .await
            .map_err(|e| PluginError::retryable("connecting to hosts").with_source(e))?;
        let staging = kiti_service::staging(kit);
        let opts = RunOptions {
            vars: i.vars,
            globals: kiti_service::executor_context(kit),
            pusher: kiti_service::image_pusher(kit, &staging)
                .map_err(|e| PluginError::fatal("Day-0 registry").with_source(e))?,
            file_pusher: kiti_service::file_pusher(kit, &staging)
                .map_err(|e| PluginError::fatal("Day-0 registry").with_source(e))?,
            exporter: Some(ImageExporter::local_runtime(staging)),
            base_dir: spec_dir,
            dry_run: false,
        };
        let report = Runner::new(Arc::new(kiti_template::Engine::new()))
            .run(&spec.spec, &inventory, &opts)
            .await
            .map_err(|e| PluginError::fatal("executor").with_source(e))?;
        if !report.success() {
            return Err(PluginError::fatal(format!(
                "executor spec `{}` failed:\n{}",
                spec.metadata.name,
                kiti_core::redact::redact(&report.to_string())
            )));
        }
        serde_json::to_value(report).map_err(|e| PluginError::fatal(format!("output: {e}")))
    }
}

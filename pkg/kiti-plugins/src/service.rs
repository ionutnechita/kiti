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

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct BuildInput {
    /// Trust and record SSH host keys of nodes not yet in `known_hosts`
    /// (services' executor `build` specs can run on nodes).
    #[serde(default)]
    accept_new_host_keys: bool,
}

fn out<T: serde::Serialize>(v: &T) -> Result<Value, PluginError> {
    serde_json::to_value(v).map_err(|e| PluginError::fatal(format!("output: {e}")))
}

#[derive(Debug)]
pub(crate) struct Build;

#[async_trait]
impl TypedPlugin for Build {
    type Input = BuildInput;
    type Output = Value;
    const NAME: &'static str = "service.build";
    const DESCRIPTION: &'static str =
        "Fetch the kit's service charts and mirror their images into the Day-0 registry.";
    // Depends on the kit and the registry, not on its input; incremental.
    const REUSABLE: bool = false;

    async fn run(&self, ctx: &PluginContext, input: BuildInput) -> Result<Value, PluginError> {
        let kit = ctx.require_kit()?;
        let version = kiti_cluster::kubernetes_version(&kit.kit.spec.cluster)
            .map_err(|e| PluginError::fatal("the cluster version").with_source(e))?;
        let unknown = crate::cluster::options(input.accept_new_host_keys).unknown_hosts;
        let r =
            crate::with_node_mirrors(kit, kiti_service::build(kit, version.as_deref(), unknown))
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
        let r = kiti_service::remove(kit, &i.name)
            .await
            .map_err(|e| PluginError::fatal("removing the service").with_source(e))?;
        let (deleted, kept) = r.map_or_else(Default::default, |r| (r.deleted, r.kept));
        Ok(serde_json::json!({"service": i.name, "deleted": deleted, "kept": kept}))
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

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PinInput {
    /// Helm repository URL (the directory holding `index.yaml`).
    repo: String,
    /// Chart name.
    chart: String,
    /// Chart version.
    version: String,
}

/// Output of `catalog.pin`.
#[derive(Debug, serde::Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PinOutput {
    name: String,
    version: String,
    /// Archive URL.
    url: String,
    /// `sha256:<hex>` of the archive.
    digest: String,
    /// The catalog entry (YAML) to review and paste under `spec.services`.
    entry: String,
}

#[derive(Debug)]
pub(crate) struct Pin;

#[async_trait]
impl TypedPlugin for Pin {
    type Input = PinInput;
    type Output = PinOutput;
    const NAME: &'static str = "catalog.pin";
    const DESCRIPTION: &'static str =
        "Download a Helm chart, check it and return a catalog entry pinned by digest.";
    // The repository may change what a version points to: always re-check.
    const REUSABLE: bool = false;

    async fn run(&self, _: &PluginContext, i: PinInput) -> Result<PinOutput, PluginError> {
        let p = kiti_service::pin_chart(&i.repo, &i.chart, &i.version)
            .await
            .map_err(|e| PluginError::fatal("pinning the chart").with_source(e))?;
        Ok(PinOutput {
            entry: p.catalog_entry(),
            name: p.name,
            version: p.version,
            url: p.url.to_string(),
            digest: p.digest,
        })
    }
}

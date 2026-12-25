// SPDX-License-Identifier: Apache-2.0
//! Image intake into the Day-0 registry (`kiti image import`,
//! `image.import`): archives, and images of the Day-0 host's Docker or
//! Podman store.

use std::path::PathBuf;

use async_trait::async_trait;
use kiti_config::LoadedKit;
use kiti_core::Workspace;
use kiti_day0::{ImportOptions, ImportedImage};
use kiti_plugin::{PluginContext, PluginError, TypedPlugin};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::OpsError;

/// Push the images of `files` (`docker save` tarballs, OCI layouts) and
/// the `local` images of the Day-0 host's container runtime into the
/// Day-0 registry. `name` names the single image of a lone archive.
/// Nodes of an existing cluster learn registries seen for the first time
/// (see [`crate::with_node_mirrors`]).
pub async fn import(
    loaded: &LoadedKit,
    files: &[PathBuf],
    local: &[String],
    name: Option<String>,
) -> Result<Vec<ImportedImage>, OpsError> {
    crate::with_node_mirrors(loaded, import_images(loaded, files, local, name)).await
}

async fn import_images(
    loaded: &LoadedKit,
    files: &[PathBuf],
    local: &[String],
    name: Option<String>,
) -> Result<Vec<ImportedImage>, OpsError> {
    let access = kiti_day0::registry_access(loaded)?;
    let mut out =
        kiti_day0::import_archives(loaded, &access, files, &ImportOptions { name }).await?;
    if local.is_empty() {
        return Ok(out);
    }
    let rt = kiti_container::Runtime::connect(kiti_container::RuntimePreference::Auto).await?;
    let scratch = Workspace::new(&loaded.base_dir).state_dir().join("tmp");
    let io = |path: &std::path::Path| {
        let path = path.to_owned();
        move |source| OpsError::Io { path, source }
    };
    kiti_core::fs::ensure_dir(&scratch, kiti_core::fs::MODE_DIR_PRIVATE).map_err(io(&scratch))?;
    for image in local {
        let dir = tempfile::Builder::new()
            .prefix("kiti-export-")
            .tempdir_in(&scratch)
            .map_err(io(&scratch))?;
        let file = dir.path().join("image.tar");
        rt.export_image(image, &file).await?;
        // The archive names the image as the runtime knows it.
        let imported = kiti_day0::import_archives(
            loaded,
            &access,
            std::slice::from_ref(&file),
            &ImportOptions::default(),
        )
        .await?;
        out.extend(imported.into_iter().map(|mut i| {
            i.file = PathBuf::from(format!("local:{image}"));
            i
        }));
    }
    Ok(out)
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ImportInput {
    /// Archives (`docker save` output, OCI layouts), relative to the
    /// workflow.
    #[serde(default)]
    files: Vec<PathBuf>,
    /// Images of the Day-0 host's Docker or Podman store, e.g.
    /// `sensor:1.4.0`.
    #[serde(default)]
    local_images: Vec<String>,
    /// Name for the one image of a single archive that does not name it.
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug)]
pub(crate) struct Import;

#[async_trait]
impl TypedPlugin for Import {
    type Input = ImportInput;
    type Output = Value;
    const NAME: &'static str = "image.import";
    const DESCRIPTION: &'static str =
        "Push image archives and local Docker/Podman images into the Day-0 registry.";
    // The archives and local images may change under the same names.
    const REUSABLE: bool = false;

    async fn run(&self, ctx: &PluginContext, i: ImportInput) -> Result<Value, PluginError> {
        if i.files.is_empty() && i.local_images.is_empty() {
            return Err(PluginError::invalid_input(
                "give `files`, `localImages` or both",
            ));
        }
        let files: Vec<PathBuf> = i.files.iter().map(|f| ctx.resolve(f)).collect();
        let images = import(ctx.require_kit()?, &files, &i.local_images, i.name)
            .await
            .map_err(|e| PluginError::fatal("importing images").with_source(e))?;
        serde_json::to_value(images).map_err(|e| PluginError::fatal(format!("output: {e}")))
    }
}

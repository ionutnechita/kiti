// SPDX-License-Identifier: Apache-2.0
//! Offline intake: images from `docker save` tarballs and OCI layouts,
//! pushed into the Day-0 registry at `<registry>/<source-host>/<repository>`
//! (the path nodes pull mirrored images from).

use std::path::{Path, PathBuf};

use kiti_config::LoadedKit;
use kiti_core::Workspace;
use kiti_core::fs::{MODE_DIR_PRIVATE, ensure_dir};
use kiti_oci::{ImageArchive, Mirror, OciError, Reference};
use serde::Serialize;

use crate::error::io;
use crate::{Day0Error, RegistryAccess};

#[derive(Clone, Debug, Default)]
pub struct ImportOptions {
    /// Image name (`nginx:1.27`, `registry.corp/app:2`) for an archive that
    /// holds one image without a full name; overrides the archive's name.
    pub name: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedImage {
    pub file: PathBuf,
    /// The image as nodes reference it (`docker.io/library/nginx:1.27`).
    pub source: String,
    /// Where it now is in the Day-0 registry.
    pub target: String,
    pub digest: String,
    pub bytes_uploaded: u64,
    /// Platforms of a multi-platform image that were not in the archive.
    #[serde(skip_serializing_if = "is_zero")]
    pub missing_platforms: usize,
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde's signature")]
fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Push every image of every archive in `files` into the registry of
/// `access`. Blobs and manifests are verified against their digests.
pub async fn import_archives(
    loaded: &LoadedKit,
    access: &RegistryAccess,
    files: &[PathBuf],
    opts: &ImportOptions,
) -> Result<Vec<ImportedImage>, Day0Error> {
    let ws = Workspace::new(&loaded.base_dir);
    let scratch = ws.state_dir().join("tmp");
    ensure_dir(&scratch, MODE_DIR_PRIVATE).map_err(io(&scratch))?;
    let client = crate::oci_client(access)?;
    let mirror = Mirror::new(&access.host)?;
    let mut out = Vec::new();
    for file in files {
        let archive = ImageArchive::open(file, &scratch).await?;
        let images = archive.images();
        if opts.name.is_some() && images.len() != 1 {
            return Err(invalid(
                file,
                format!(
                    "holds {} images; a name can only be given for one",
                    images.len()
                ),
            ));
        }
        for image in images {
            let name = opts.name.as_deref().or(image.name.as_deref());
            let src = source_reference(file, name)?;
            if let Some(d) = src.digest()
                && *d != image.manifest.digest
            {
                return Err(OciError::DigestMismatch {
                    what: format!("image {src} in {}", file.display()),
                    expected: d.to_string(),
                    actual: image.manifest.digest.to_string(),
                }
                .into());
            }
            let dst = mirror.rewrite(&src)?;
            crate::mirror::record_sources(access, std::iter::once(src.registry()))?;
            crate::mirror::ensure_projects(access, std::iter::once(&dst)).await?;
            tracing::info!(file = %file.display(), %src, %dst, "importing image");
            let r = client.push_archive_image(&archive, image, &dst).await?;
            if r.missing_platforms > 0 {
                tracing::warn!(%src, missing = r.missing_platforms,
                    "the archive holds one platform of a multi-platform image; imported that platform only");
            }
            out.push(ImportedImage {
                file: file.clone(),
                source: src.to_string(),
                target: dst.to_string(),
                digest: r.digest.map(|d| d.to_string()).unwrap_or_default(),
                bytes_uploaded: r.bytes_uploaded,
                missing_platforms: r.missing_platforms,
            });
        }
    }
    Ok(out)
}

fn invalid(file: &Path, reason: String) -> Day0Error {
    OciError::InvalidArchive {
        path: file.to_owned(),
        reason,
    }
    .into()
}

/// The reference an archive image is imported as. A bare tag (what some
/// tools record) is not a name.
fn source_reference(file: &Path, name: Option<&str>) -> Result<Reference, Day0Error> {
    let Some(n) = name.filter(|n| n.contains('/') || n.contains(':') || n.contains('@')) else {
        return Err(invalid(
            file,
            format!(
                "has an image without a name{}; pass `--name <image>`",
                name.map(|t| format!(" (only the tag `{t}`)"))
                    .unwrap_or_default()
            ),
        ));
    };
    Ok(Reference::parse(n)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let f = Path::new("x.tar");
        assert_eq!(
            source_reference(f, Some("nginx:1.27")).unwrap().to_string(),
            "docker.io/library/nginx:1.27"
        );
        assert!(source_reference(f, Some("latest")).is_err());
        assert!(source_reference(f, None).is_err());
    }
}

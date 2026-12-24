// SPDX-License-Identifier: Apache-2.0
//! Copying images and OCI charts into the Day-0 registry.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use kiti_day0::RegistryAccess;
use kiti_oci::{Client, ClientOptions, CopyOptions, Credentials, Mirror, Platforms, Reference};
use serde::Serialize;

use crate::ServiceError;

/// An OCI client that trusts and logs in to the Day-0 registry (and
/// reaches it without proxy); other registries are anonymous.
pub fn oci_client(access: &RegistryAccess) -> Result<Client, ServiceError> {
    let mut credentials = HashMap::new();
    credentials.insert(
        access.host.clone(),
        Credentials::new(
            access.credentials.username.clone(),
            access.credentials.password.clone(),
        ),
    );
    Ok(Client::new(ClientOptions {
        extra_ca_pem: access.ca_pem.clone(),
        no_proxy: vec![access.host.clone()],
        credentials,
        ..ClientOptions::default()
    })?)
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MirroredImage {
    pub source: String,
    pub target: String,
    pub digest: String,
    pub bytes_copied: u64,
    /// Nothing had to be copied.
    pub up_to_date: bool,
}

/// Copy every image into the registry at
/// `<registry>/<source-host>/<repository>`, all platforms (so digests stay
/// those of the source and digest-pinned references keep working).
pub async fn mirror_images(
    client: &Client,
    access: &RegistryAccess,
    images: &BTreeSet<String>,
) -> Result<Vec<MirroredImage>, ServiceError> {
    let mirror = Mirror::new(&access.host)?;
    let mut out = Vec::with_capacity(images.len());
    for image in images {
        let src = Reference::parse(image)?;
        let dst = mirror.rewrite(&src)?;
        let opts = CopyOptions {
            platforms: Platforms::All,
            ..CopyOptions::default()
        };
        tracing::info!(%src, %dst, "mirroring image");
        let r = client.copy(&src, &dst, &opts).await?;
        out.push(MirroredImage {
            source: image.clone(),
            target: dst.to_string(),
            digest: r.digest.to_string(),
            bytes_copied: r.bytes_copied,
            up_to_date: r.manifests_copied == 0 && r.blobs_copied == 0 && r.blobs_mounted == 0,
        });
    }
    Ok(out)
}

/// Pull an OCI Helm chart (pinned by digest) into the workspace cache,
/// keyed by digest. An existing file is reused.
pub async fn pull_chart(
    client: &Client,
    reference: &str,
    cache_dir: &Path,
) -> Result<PathBuf, ServiceError> {
    let r = Reference::parse(reference)?;
    let digest = r
        .digest()
        .ok_or_else(|| ServiceError::Catalog {
            origin: reference.to_owned(),
            message: "OCI charts must be pinned by digest".into(),
        })?
        .to_string();
    let dir = cache_dir.join("charts");
    kiti_core::fs::ensure_dir(&dir, kiti_core::fs::MODE_DIR_PRIVATE).map_err(|source| {
        ServiceError::Io {
            path: dir.clone(),
            source,
        }
    })?;
    let path = dir.join(format!("{}.tgz", digest.replace(':', "-")));
    if !path.exists() {
        client.pull_helm_chart(&r, &path).await?;
    }
    Ok(path)
}

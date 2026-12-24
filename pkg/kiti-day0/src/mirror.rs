// SPDX-License-Identifier: Apache-2.0
//! Copying images into the Day-0 registry.

use std::collections::{BTreeSet, HashMap};

use crate::RegistryAccess;
use kiti_oci::{Client, ClientOptions, CopyOptions, Credentials, Mirror, Platforms, Reference};
use serde::Serialize;

use crate::Day0Error;

/// An OCI client that trusts and logs in to the Day-0 registry (and
/// reaches it without proxy); other registries are anonymous.
pub fn oci_client(access: &RegistryAccess) -> Result<Client, Day0Error> {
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
) -> Result<Vec<MirroredImage>, Day0Error> {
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

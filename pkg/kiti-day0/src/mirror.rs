// SPDX-License-Identifier: Apache-2.0
//! Copying images into the Day-0 registry.

use std::collections::BTreeSet;

use kiti_api::v1alpha1::RegistryBackend;

use crate::RegistryAccess;
use kiti_oci::{Client, ClientOptions, CopyOptions, Credentials, Mirror, Platforms, Reference};
use serde::Serialize;

use crate::Day0Error;

/// An OCI client that trusts and logs in to the Day-0 registry (and
/// reaches it without proxy); source registries go through the kit's proxy
/// with the logins of [`RegistryAccess::upstream`] (anonymous otherwise).
pub fn oci_client(access: &RegistryAccess) -> Result<Client, Day0Error> {
    let mut credentials = access.upstream.credentials.clone();
    credentials.insert(
        access.host.clone(),
        Credentials::new(
            access.credentials.username.clone(),
            access.credentials.password.clone(),
        ),
    );
    Ok(Client::new(ClientOptions {
        extra_ca_pem: access.ca_pem.clone(),
        proxy: crate::proxy::proxy_config(access.upstream.proxy.as_ref()),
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
    let mut pairs = Vec::with_capacity(images.len());
    for image in images {
        let src = Reference::parse(image)?;
        let dst = mirror.rewrite(&src)?;
        pairs.push((image, src, dst));
    }
    record_sources(access, pairs.iter().map(|(_, s, _)| s.registry()))?;
    ensure_projects(access, pairs.iter().map(|(_, _, d)| d)).await?;
    let mut out = Vec::with_capacity(pairs.len());
    for (image, src, dst) in pairs {
        let opts = CopyOptions {
            platforms: Platforms::All,
            ..CopyOptions::default()
        };
        tracing::info!(%src, %dst, "mirroring image");
        let r = client.copy(&src, &dst, &opts).await?;
        out.push(MirroredImage {
            source: image.to_owned(),
            target: dst.to_string(),
            digest: r.digest.to_string(),
            bytes_copied: r.bytes_copied,
            up_to_date: r.manifests_copied == 0 && r.blobs_copied == 0 && r.blobs_mounted == 0,
        });
    }
    Ok(out)
}

/// Record the source registries of a mirror run, so nodes pull them
/// through the Day-0 registry; warn about those nodes set up earlier do
/// not know yet.
pub(crate) fn record_sources<'a>(
    access: &RegistryAccess,
    sources: impl Iterator<Item = &'a str>,
) -> Result<(), Day0Error> {
    let known: BTreeSet<String> = access
        .mirrored_upstreams()
        .into_iter()
        .map(|u| u.host)
        .collect();
    let own = access.host.to_ascii_lowercase();
    let hosts: BTreeSet<String> = sources
        .map(str::to_ascii_lowercase)
        .filter(|h| *h != own)
        .collect();
    if let Some(file) = &access.mirrors_file {
        crate::containerd::record_registries(file, &hosts)?;
    }
    for h in hosts.difference(&known) {
        tracing::warn!(
            registry = %h,
            "new upstream registry: nodes set up before now pull it from the internet; run `kiti cluster build` again to point them at the Day-0 registry"
        );
    }
    Ok(())
}

/// For a Harbor registry, create the project (first path segment) of every
/// target before pushing; other registries need nothing.
pub(crate) async fn ensure_projects<'a>(
    access: &RegistryAccess,
    targets: impl Iterator<Item = &'a Reference>,
) -> Result<(), Day0Error> {
    if access.backend != RegistryBackend::Harbor {
        return Ok(());
    }
    let projects: BTreeSet<&str> = targets
        .filter_map(|r| r.repository().split('/').next())
        .collect();
    if projects.is_empty() {
        return Ok(());
    }
    kiti_registry::ensure_harbor_projects(
        &format!("https://{}", access.host),
        access.ca_pem.as_deref(),
        &access.credentials,
        projects,
    )
    .await?;
    Ok(())
}

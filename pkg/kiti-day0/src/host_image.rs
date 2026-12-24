// SPDX-License-Identifier: Apache-2.0
//! Images the Day-0 host itself runs (KIND node images, Ironic) in the
//! host's image store.
//!
//! The pinned reference (`<repo>:<tag>@sha256:<digest>`) is the only source
//! of truth. When the host store lacks it, kiti copies it out of the Day-0
//! registry (where `--download-only` and `kiti image import` put it),
//! verifying every manifest and blob, and loads it as an OCI archive that
//! keeps the pinned digest, so the reference resolves exactly as after
//! `docker pull <repo>@<digest>`. Only when the registry does not hold it
//! either is it left to the runtime to pull from upstream.

use std::path::Path;

use kiti_container::RuntimeKind;
use kiti_core::Workspace;
use kiti_core::fs::{MODE_DIR_PRIVATE, ensure_dir};
use kiti_exec::{Cmd, Local, Transport};
use kiti_oci::{Descriptor, Digest, Manifest, ManifestKind, Mirror, Platform, Reference};
use serde::Serialize;

use crate::error::io;
use crate::{Day0Error, RegistryAccess};

/// Annotation containerd, Docker and Podman read the image name from.
const IMAGE_NAME: &str = "io.containerd.image.name";

/// Where [`ensure_host_image`] found the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HostImageSource {
    /// Already in the host's image store.
    HostStore,
    /// Loaded from the Day-0 registry.
    Registry,
    /// In neither: left to the runtime to pull from upstream.
    Upstream,
}

fn cli(runtime: RuntimeKind) -> &'static str {
    match runtime {
        RuntimeKind::Docker => "docker",
        RuntimeKind::Podman => "podman",
    }
}

/// Whether the host store resolves `image`, asked through the runtime's
/// CLI (what `kind` uses too).
async fn present(runtime: RuntimeKind, image: &str) -> Result<bool, Day0Error> {
    let cmd = Cmd::new([
        cli(runtime),
        "image",
        "inspect",
        "--format",
        "{{.Id}}",
        image,
    ]);
    Ok(Local::default().exec(&cmd).await?.success())
}

/// Make the pinned `image` available in the host's image store of
/// `runtime` without the internet whenever the store or the Day-0 registry
/// has it.
pub async fn ensure_host_image(
    ws: &Workspace,
    runtime: RuntimeKind,
    access: &RegistryAccess,
    image: &str,
) -> Result<HostImageSource, Day0Error> {
    if present(runtime, image).await? {
        return Ok(HostImageSource::HostStore);
    }
    let src = Reference::parse(image)?;
    let pinned = src
        .digest()
        .cloned()
        .ok_or_else(|| Day0Error::HostImageUnpinned(image.to_owned()))?;
    let from = Mirror::new(&access.host)?.rewrite(&src)?.without_tag();
    let client = crate::oci_client(access)?;
    if client.head_manifest(&from).await?.is_none() {
        tracing::info!(%image, registry = %access.host,
            "image neither in the host store nor in the Day-0 registry; pulled from upstream");
        return Ok(HostImageSource::Upstream);
    }
    tracing::info!(%image, %from, "loading the image from the Day-0 registry");
    let top = client.get_manifest(&from).await?;
    let platform = Platform::new("linux", host_arch()?, None);
    let image_manifest = match top.parse()? {
        ManifestKind::Image(_) => top.clone(),
        ManifestKind::Index(index) => {
            let child = select(&index.manifests, &platform)
                .ok_or_else(|| Day0Error::HostImagePlatform {
                    image: image.to_owned(),
                    platform: platform.to_string(),
                })?
                .digest
                .clone();
            client
                .get_manifest(&from.clone().with_digest(child))
                .await?
        }
    };
    let ManifestKind::Image(m) = image_manifest.parse()? else {
        return Err(Day0Error::HostImagePlatform {
            image: image.to_owned(),
            platform: platform.to_string(),
        });
    };

    let scratch = ws.state_dir().join("tmp");
    ensure_dir(&scratch, MODE_DIR_PRIVATE).map_err(io(&scratch))?;
    let tmp = tempfile::Builder::new()
        .prefix("host-image-")
        .tempdir_in(&scratch)
        .map_err(io(&scratch))?;
    let layout = tmp.path().join("layout");
    let blobs = layout.join("blobs").join("sha256");
    ensure_dir(&blobs, MODE_DIR_PRIVATE).map_err(io(&blobs))?;
    for manifest in [&top, &image_manifest] {
        let p = blob_path(&blobs, &manifest.digest);
        std::fs::write(&p, &manifest.bytes).map_err(io(&p))?;
    }
    for blob in m.blobs() {
        client
            .pull_blob_to_file(
                &from,
                &blob.digest,
                Some(blob.size),
                &blob_path(&blobs, &blob.digest),
            )
            .await?;
    }
    let name = src.without_tag().to_string();
    let files = [
        ("oci-layout", br#"{"imageLayoutVersion":"1.0.0"}"#.to_vec()),
        ("index.json", layout_index(&top, &name)),
    ];
    for (f, data) in files {
        let p = layout.join(f);
        std::fs::write(&p, data).map_err(io(&p))?;
    }
    let archive = tmp.path().join("image.tar");
    let (l, a) = (layout.clone(), archive.clone());
    tokio::task::spawn_blocking(move || write_tar(&l, &a))
        .await
        .expect("tar task panicked")
        .map_err(io(&archive))?;
    // The layout is in the archive now; free the space before loading.
    std::fs::remove_dir_all(&layout).map_err(io(&layout))?;
    let a = archive.to_string_lossy().into_owned();
    let cmd = Cmd::new([cli(runtime), "load", "--input", a.as_str()])
        .timeout(std::time::Duration::from_mins(15));
    Local::default().run(&cmd).await?;
    if !present(runtime, image).await? {
        return Err(Day0Error::HostImageNotLoaded {
            image: image.to_owned(),
            digest: pinned.to_string(),
        });
    }
    Ok(HostImageSource::Registry)
}

fn host_arch() -> Result<&'static str, Day0Error> {
    match std::env::consts::ARCH {
        "x86_64" => Ok("amd64"),
        "aarch64" => Ok("arm64"),
        other => Err(Day0Error::HostImageArch(other)),
    }
}

fn blob_path(blobs: &Path, d: &Digest) -> std::path::PathBuf {
    blobs.join(d.hex())
}

/// The manifest for `platform` in an index; attestations and other
/// non-image entries carry no matching platform and are never chosen.
fn select<'a>(manifests: &'a [Descriptor], platform: &Platform) -> Option<&'a Descriptor> {
    manifests.iter().find(|d| {
        kiti_oci::manifest::is_image_manifest(&d.media_type)
            && d.platform.as_ref().is_some_and(|p| platform.matches(p))
    })
}

/// `index.json` of the layout: the top manifest, named by digest (the
/// name `docker pull <repo>@<digest>` gives an image).
fn layout_index(top: &Manifest, name: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.index.v1+json",
        "manifests": [{
            "mediaType": top.media_type,
            "digest": top.digest.to_string(),
            "size": top.size(),
            "annotations": { IMAGE_NAME: name },
        }],
    }))
    .expect("JSON value serialises")
}

fn write_tar(layout: &Path, archive: &Path) -> std::io::Result<()> {
    let file = std::fs::File::create(archive)?;
    let mut b = tar::Builder::new(std::io::BufWriter::new(file));
    b.follow_symlinks(false);
    b.append_dir_all(".", layout)?;
    b.into_inner()?
        .into_inner()
        .map_err(std::io::IntoInnerError::into_error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desc(media: &str, digest_byte: char, platform: Option<(&str, &str)>) -> Descriptor {
        serde_json::from_value(serde_json::json!({
            "mediaType": media,
            "digest": format!("sha256:{}", digest_byte.to_string().repeat(64)),
            "size": 1,
            "platform": platform.map(|(os, arch)| serde_json::json!({"os": os, "architecture": arch})),
        }))
        .unwrap()
    }

    #[test]
    fn selects_the_host_platform_image() {
        let oci = "application/vnd.oci.image.manifest.v1+json";
        let list = [
            desc(oci, 'a', Some(("unknown", "unknown"))),
            desc(oci, 'b', Some(("linux", "arm64"))),
            desc(oci, 'c', Some(("linux", "amd64"))),
        ];
        let amd64 = Platform::new("linux", "amd64", None);
        assert_eq!(select(&list, &amd64).unwrap().digest.hex(), "c".repeat(64));
        assert!(select(&list[..2], &amd64).is_none());
        let nested = [desc(
            "application/vnd.oci.image.index.v1+json",
            'd',
            Some(("linux", "amd64")),
        )];
        assert!(select(&nested, &amd64).is_none());
    }

    #[test]
    fn layout_keeps_the_pinned_digest_and_names_it() {
        let bytes = br#"{"schemaVersion":2,"mediaType":"application/vnd.oci.image.index.v1+json","manifests":[]}"#;
        let top = Manifest::from_bytes(bytes.to_vec().into(), None).unwrap();
        let name = "docker.io/kindest/node@sha256:".to_owned() + &"e".repeat(64);
        let v: serde_json::Value = serde_json::from_slice(&layout_index(&top, &name)).unwrap();
        let m = &v["manifests"][0];
        assert_eq!(m["digest"], top.digest.to_string());
        assert_eq!(m["mediaType"], "application/vnd.oci.image.index.v1+json");
        assert_eq!(m["size"], top.size());
        assert_eq!(m["annotations"][IMAGE_NAME], name);
    }

    #[test]
    fn pinned_reference_names_the_image_by_digest() {
        let src = Reference::parse(
            "kindest/node:v1.37.0@sha256:a1ed56cfb0e7b93589bdf97c8cd566405a265939e3620fc4f5de89adff580ae5",
        )
        .unwrap();
        let name = src.clone().without_tag().to_string();
        assert!(name.starts_with("docker.io/kindest/node@sha256:"), "{name}");
        let to = Mirror::new("10.0.0.1:5000")
            .unwrap()
            .rewrite(&src)
            .unwrap()
            .without_tag();
        assert!(
            to.to_string()
                .starts_with("10.0.0.1:5000/docker.io/kindest/node@sha256:"),
            "{to}"
        );
    }
}

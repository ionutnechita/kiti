// SPDX-License-Identifier: Apache-2.0
//! The pinned `kind` binary and node images.

use std::path::{Path, PathBuf};

use kiti_artifact::{Cache, Digest, Downloader, DownloaderOptions};
use kiti_core::Workspace;
use kiti_core::fs::{MODE_DIR_PRIVATE, ensure_dir};

use crate::KindError;
use crate::error::io;

/// The `kind` release kiti uses.
pub const KIND_VERSION: &str = "v0.33.0";

/// (arch, sha256) of the release binaries.
const BINARIES: &[(&str, &str)] = &[
    (
        "amd64",
        "aee6151561422756b764a4ae28e7f44cda5af5a9eead3cc9985112b1de8d8e0d",
    ),
    (
        "arm64",
        "20022bee6cfcd5086cb7234d218e3454e6090022f2a8f55d1fa7fcf42c3867a2",
    ),
];

/// Node images published for [`KIND_VERSION`], newest first; the first is
/// the default.
pub const NODE_IMAGES: &[(&str, &str)] = &[
    (
        "v1.37.0",
        "kindest/node:v1.37.0@sha256:a1ed56cfb0e7b93589bdf97c8cd566405a265939e3620fc4f5de89adff580ae5",
    ),
    (
        "v1.36.4",
        "kindest/node:v1.36.4@sha256:099e049362a1526b2db71494e1947aae99bd16290d7c895f2b7ea312e3cbfaed",
    ),
    (
        "v1.35.8",
        "kindest/node:v1.35.8@sha256:07b2536e30b803ed61d1677a79df6115f798ce64c80f9e22f6ed45afd09323c0",
    ),
    (
        "v1.34.11",
        "kindest/node:v1.34.11@sha256:44e222ee2132dab25ff87301682f89eb82c7880ea3a1bf543bfe9708fd08d67d",
    ),
];

/// The load balancer `kind` runs in front of more than one control-plane
/// node: the image [`KIND_VERSION`] names (`pkg/cluster/internal/loadbalancer`),
/// pinned. `kind` runs it by tag ([`LOAD_BALANCER_TAG`]), so kiti loads the
/// pinned digest into the host store and tags it before `kind create`.
pub const LOAD_BALANCER_IMAGE: &str = "docker.io/envoyproxy/envoy:v1.36.2@sha256:4972515dd9a069b44beb43cebba7851596e72a8c61cd7a7c33d8f48efc5280ba";

/// The reference `kind` runs the load balancer by.
pub const LOAD_BALANCER_TAG: &str = "docker.io/envoyproxy/envoy:v1.36.2";

/// Every image a cluster of `control_planes` control-plane nodes runs on
/// the host: the node image, plus the load balancer when there is more
/// than one control-plane node.
pub fn host_images(node_image: &str, control_planes: u8) -> Vec<&str> {
    let mut images = vec![node_image];
    if control_planes > 1 {
        images.push(LOAD_BALANCER_IMAGE);
    }
    images
}

/// The node image for a requested Kubernetes version: exact (`v1.36.4`)
/// or by minor (`1.36`, `v1.36`). `None` selects the default.
pub fn node_image(version: Option<&str>) -> Result<&'static str, KindError> {
    Ok(release(version)?.1)
}

/// The Kubernetes version of the node image [`node_image`] selects.
pub fn kubernetes_version(version: Option<&str>) -> Result<&'static str, KindError> {
    Ok(release(version)?.0)
}

fn release(version: Option<&str>) -> Result<(&'static str, &'static str), KindError> {
    let Some(v) = version else {
        return Ok(NODE_IMAGES[0]);
    };
    let want = if v.starts_with('v') {
        v.to_owned()
    } else {
        format!("v{v}")
    };
    NODE_IMAGES
        .iter()
        .find(|(k, _)| *k == want || k.strip_prefix(&want).is_some_and(|r| r.starts_with('.')))
        .copied()
        .ok_or_else(|| KindError::UnsupportedVersion {
            requested: v.to_owned(),
            kind: KIND_VERSION,
            supported: NODE_IMAGES
                .iter()
                .map(|(k, _)| *k)
                .collect::<Vec<_>>()
                .join(", "),
        })
}

fn arch() -> Result<&'static str, KindError> {
    match std::env::consts::ARCH {
        "x86_64" => Ok("amd64"),
        "aarch64" => Ok("arm64"),
        other => Err(KindError::UnsupportedArch(other)),
    }
}

/// Path of the verified `kind` binary in the workspace, downloading it
/// on first use.
pub(crate) async fn ensure_kind(
    ws: &Workspace,
    download: &DownloaderOptions,
) -> Result<PathBuf, KindError> {
    let arch = arch()?;
    let sha = BINARIES
        .iter()
        .find(|(a, _)| *a == arch)
        .map(|(_, s)| *s)
        .ok_or(KindError::UnsupportedArch(arch))?;
    let bin_dir = ws.state_dir().join("bin");
    let target = bin_dir.join(format!("kind-{KIND_VERSION}"));
    let digest: Digest = format!("sha256:{sha}").parse()?;
    if verified(&target, &digest).await {
        return Ok(target);
    }
    let url = format!(
        "https://github.com/kubernetes-sigs/kind/releases/download/{KIND_VERSION}/kind-linux-{arch}"
    )
    .parse()
    .expect("static URL");
    let downloader = Downloader::new(download.clone())?;
    let cached = Cache::new(ws.cache_dir())
        .get_or_fetch(&downloader, &url, &digest)
        .await?;
    ensure_dir(&bin_dir, MODE_DIR_PRIVATE).map_err(io(&bin_dir))?;
    let data = tokio::fs::read(&cached).await.map_err(io(&cached))?;
    kiti_core::fs::write_atomic(&target, &data, 0o755).map_err(io(&target))?;
    Ok(target)
}

async fn verified(path: &Path, digest: &Digest) -> bool {
    match tokio::fs::read(path).await {
        Ok(data) => Digest::compute(digest.algorithm(), &data) == *digest,
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_selection() {
        assert_eq!(node_image(None).unwrap(), NODE_IMAGES[0].1);
        assert!(
            node_image(Some("v1.36.4"))
                .unwrap()
                .contains("v1.36.4@sha256:")
        );
        assert!(node_image(Some("1.35")).unwrap().contains("v1.35.8@"));
        assert!(node_image(Some("v1.34")).unwrap().contains("v1.34.11@"));
        // `v1.3` must not match `v1.37.0`.
        assert!(node_image(Some("v1.3")).is_err());
        let e = node_image(Some("1.20")).unwrap_err();
        assert!(matches!(e, KindError::UnsupportedVersion { .. }));
    }

    #[test]
    fn load_balancer_only_with_several_control_planes() {
        let node = NODE_IMAGES[0].1;
        assert_eq!(host_images(node, 1), [node]);
        assert_eq!(host_images(node, 3), [node, LOAD_BALANCER_IMAGE]);
        // The pinned image is the tag `kind` runs, plus its digest.
        let (tag, digest) = LOAD_BALANCER_IMAGE.split_once('@').unwrap();
        assert_eq!(tag, LOAD_BALANCER_TAG);
        assert!(digest.starts_with("sha256:") && digest.len() == 71);
    }
}

// SPDX-License-Identifier: Apache-2.0
//! The RKE2 releases kiti installs: pinned tarball digests and image lists.
//!
//! Digests come from each release's `sha256sum-<arch>.txt`; the image lists
//! in `images/<version>/` are the release's `rke2-images-<component>.linux-amd64.txt`
//! (verified against the same checksum files, identical for arm64).

use std::collections::BTreeSet;
use std::path::PathBuf;

use kiti_api::v1alpha1::Rke2Cni;
use kiti_artifact::{Cache, Digest, Downloader, DownloaderOptions};
use kiti_core::Workspace;
use kiti_nodes::Arch;

use crate::Rke2Error;

/// One pinned RKE2 release.
#[derive(Debug)]
pub struct Release {
    pub version: &'static str,
    /// (arch, sha256 of `rke2.linux-<arch>.tar.gz`).
    tarballs: &'static [(Arch, &'static str)],
    core: &'static str,
    canal: &'static str,
    calico: &'static str,
    cilium: &'static str,
}

macro_rules! images {
    ($v:literal, $c:literal) => {
        include_str!(concat!("../images/", $v, "/", $c, ".txt"))
    };
}

/// Supported releases, newest first; the first is the default.
pub const RELEASES: &[Release] = &[
    Release {
        version: "v1.35.12+rke2r1",
        tarballs: &[
            (
                Arch::Amd64,
                "4aebccc2e94a577e3a28790073e41024a6acc70e071a6e3a039c1906ba89c29d",
            ),
            (
                Arch::Arm64,
                "38e352a78e65ce0e86e7fc6ada2ddf8b9e5a6ec8e4097e040ab6ed352019bad6",
            ),
        ],
        core: images!("v1.35.12+rke2r1", "core"),
        canal: images!("v1.35.12+rke2r1", "canal"),
        calico: images!("v1.35.12+rke2r1", "calico"),
        cilium: images!("v1.35.12+rke2r1", "cilium"),
    },
    Release {
        version: "v1.34.13+rke2r1",
        tarballs: &[
            (
                Arch::Amd64,
                "d4a4aadbdf0e998c217e24537e8cd0b31e4e9b699e66f405148c9001a160d3b1",
            ),
            (
                Arch::Arm64,
                "392dbc1ac6709b0e084115c8988322228910dec47ab28701146cdc53c572b0d5",
            ),
        ],
        core: images!("v1.34.13+rke2r1", "core"),
        canal: images!("v1.34.13+rke2r1", "canal"),
        calico: images!("v1.34.13+rke2r1", "calico"),
        cilium: images!("v1.34.13+rke2r1", "cilium"),
    },
];

/// The release for `spec.cluster.version` (`None`: the default).
pub(crate) fn release(version: Option<&str>) -> Result<&'static Release, Rke2Error> {
    let Some(v) = version else {
        return Ok(&RELEASES[0]);
    };
    RELEASES
        .iter()
        .find(|r| r.version == v)
        .ok_or_else(|| Rke2Error::UnsupportedVersion {
            requested: v.to_owned(),
            supported: RELEASES
                .iter()
                .map(|r| r.version)
                .collect::<Vec<_>>()
                .join(", "),
        })
}

impl Release {
    /// `rke2.linux-<arch>.tar.gz`.
    pub fn tarball_name(arch: Arch) -> String {
        format!("rke2.linux-{}.tar.gz", arch.as_str())
    }

    pub fn tarball_digest(&self, arch: Arch) -> Result<Digest, Rke2Error> {
        let sha = self
            .tarballs
            .iter()
            .find(|(a, _)| *a == arch)
            .map(|(_, s)| *s)
            .ok_or(Rke2Error::NoArtifact {
                version: self.version,
                arch: arch.as_str(),
            })?;
        Ok(format!("sha256:{sha}").parse().expect("pinned digest"))
    }

    /// Download URL of the tarball for `arch`.
    pub fn tarball_url(&self, arch: Arch) -> url::Url {
        format!(
            "https://github.com/rancher/rke2/releases/download/{}/{}",
            self.version.replace('+', "%2B"),
            Self::tarball_name(arch)
        )
        .parse()
        .expect("static URL")
    }

    /// The verified tarball in the workspace cache, downloaded on first use.
    pub async fn tarball(
        &self,
        ws: &Workspace,
        arch: Arch,
        download: &DownloaderOptions,
    ) -> Result<(PathBuf, Digest), Rke2Error> {
        let digest = self.tarball_digest(arch)?;
        let downloader = Downloader::new(download.clone())?;
        let path = Cache::new(ws.cache_dir())
            .get_or_fetch(&downloader, &self.tarball_url(arch), &digest)
            .await?;
        Ok((path, digest))
    }

    /// Images the cluster pulls: core components plus the chosen CNI.
    pub fn images(&self, cni: Rke2Cni) -> BTreeSet<String> {
        let cni = match cni {
            Rke2Cni::Canal => self.canal,
            Rke2Cni::Calico => self.calico,
            Rke2Cni::Cilium => self.cilium,
            Rke2Cni::None => "",
        };
        self.core
            .lines()
            .chain(cni.lines())
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// The core image whose reference starts with `prefix`.
    pub fn image(&self, prefix: &str) -> Option<&'static str> {
        self.core
            .lines()
            .map(str::trim)
            .find(|l| l.starts_with(prefix))
    }
}

/// The version printed by `rke2 --version` (`rke2 version v1.35.12+rke2r1 (abc)`).
pub(crate) fn parse_version(out: &str) -> Option<&str> {
    out.lines()
        .next()?
        .split_whitespace()
        .find(|w| w.starts_with('v') && w.contains("+rke2"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_lookup() {
        assert_eq!(release(None).unwrap().version, RELEASES[0].version);
        assert_eq!(
            release(Some("v1.34.13+rke2r1")).unwrap().version,
            "v1.34.13+rke2r1"
        );
        let err = release(Some("v1.30.0+rke2r1")).unwrap_err().to_string();
        assert!(err.contains("v1.30.0+rke2r1"), "{err}");
    }

    #[test]
    fn every_release_is_complete() {
        for r in RELEASES {
            for arch in [Arch::Amd64, Arch::Arm64] {
                r.tarball_digest(arch).unwrap();
            }
            let core = r.images(Rke2Cni::None);
            assert!(
                core.iter()
                    .any(|i| i.starts_with("docker.io/rancher/rke2-runtime:")),
                "{}",
                r.version
            );
            for cni in [Rke2Cni::Canal, Rke2Cni::Calico, Rke2Cni::Cilium] {
                assert!(r.images(cni).len() > core.len(), "{} {cni:?}", r.version);
            }
            assert!(core.iter().all(|i| !i.contains(char::is_whitespace)));
        }
    }

    #[test]
    fn url_escapes_plus() {
        let u = RELEASES[0].tarball_url(Arch::Amd64).to_string();
        assert!(
            u.ends_with("/v1.35.12%2Brke2r1/rke2.linux-amd64.tar.gz"),
            "{u}"
        );
    }

    #[test]
    fn version_output() {
        assert_eq!(
            parse_version("rke2 version v1.35.12+rke2r1 (0123abc)\ngo version go1.25\n"),
            Some("v1.35.12+rke2r1")
        );
        assert_eq!(parse_version("garbage"), None);
    }
}

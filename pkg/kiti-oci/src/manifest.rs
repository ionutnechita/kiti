// SPDX-License-Identifier: Apache-2.0
//! Manifests, indexes, descriptors and platforms.
//!
//! Manifests are kept as the raw bytes the registry served, together with
//! their digest: re-serialising would change the digest. The parsed views
//! ([`ImageManifest`], [`ImageIndex`]) only read the fields kiti needs.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use bytes::Bytes;
use kiti_artifact::Digest;
use serde::{Deserialize, Deserializer};

use crate::OciError;

/// OCI image index.
pub const OCI_INDEX: &str = "application/vnd.oci.image.index.v1+json";
/// OCI image manifest.
pub const OCI_MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
/// Docker schema 2 manifest list.
pub const DOCKER_MANIFEST_LIST: &str = "application/vnd.docker.distribution.manifest.list.v2+json";
/// Docker schema 2 image manifest.
pub const DOCKER_MANIFEST: &str = "application/vnd.docker.distribution.manifest.v2+json";
/// Helm chart config (OCI artifact).
pub const HELM_CONFIG: &str = "application/vnd.cncf.helm.config.v1+json";
/// Helm chart content layer (`.tgz`).
pub const HELM_CHART_LAYER: &str = "application/vnd.cncf.helm.chart.content.v1.tar+gzip";

/// Every manifest media type the client accepts, in `Accept` order.
pub const MANIFEST_MEDIA_TYPES: [&str; 4] = [
    OCI_INDEX,
    OCI_MANIFEST,
    DOCKER_MANIFEST_LIST,
    DOCKER_MANIFEST,
];

/// Whether `media_type` is an index or manifest list.
pub fn is_index(media_type: &str) -> bool {
    media_type == OCI_INDEX || media_type == DOCKER_MANIFEST_LIST
}

/// Whether `media_type` is an image (or artifact) manifest.
pub fn is_image_manifest(media_type: &str) -> bool {
    media_type == OCI_MANIFEST || media_type == DOCKER_MANIFEST
}

/// A content descriptor.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Descriptor {
    pub media_type: String,
    #[serde(deserialize_with = "de_digest")]
    pub digest: Digest,
    pub size: u64,
    #[serde(default)]
    pub platform: Option<Platform>,
    #[serde(default)]
    pub artifact_type: Option<String>,
    #[serde(default)]
    pub annotations: BTreeMap<String, String>,
}

/// An OS/architecture pair, optionally with a CPU variant.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize)]
pub struct Platform {
    pub os: String,
    pub architecture: String,
    #[serde(default)]
    pub variant: Option<String>,
    #[serde(default, rename = "os.version")]
    pub os_version: Option<String>,
}

impl Platform {
    pub fn new(os: &str, architecture: &str, variant: Option<&str>) -> Self {
        Self {
            os: os.to_owned(),
            architecture: architecture.to_owned(),
            variant: variant.map(str::to_owned),
            os_version: None,
        }
    }

    /// Whether a manifest for `candidate` satisfies this requested platform.
    ///
    /// OS and architecture must be equal; a requested variant must match
    /// (`arm64` without a variant is `v8`); no requested variant accepts any.
    pub fn matches(&self, candidate: &Platform) -> bool {
        if self.os != candidate.os || self.architecture != candidate.architecture {
            return false;
        }
        match &self.variant {
            None => true,
            Some(want) => {
                let default = (self.architecture == "arm64").then_some("v8");
                candidate.variant.as_deref().or(default) == Some(want.as_str())
            }
        }
    }
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.os, self.architecture)?;
        if let Some(v) = &self.variant {
            write!(f, "/{v}")?;
        }
        Ok(())
    }
}

impl FromStr for Platform {
    type Err = OciError;

    /// `os/arch[/variant]`, e.g. `linux/arm64/v8`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parts: Vec<&str> = s.split('/').collect();
        let ok = |p: &str| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
        };
        match parts.as_slice() {
            [os, arch] if ok(os) && ok(arch) => Ok(Self::new(os, arch, None)),
            [os, arch, v] if ok(os) && ok(arch) && ok(v) => Ok(Self::new(os, arch, Some(v))),
            _ => Err(OciError::InvalidPlatform {
                input: s.to_owned(),
            }),
        }
    }
}

/// An image or artifact manifest (OCI or Docker schema 2).
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageManifest {
    #[serde(default)]
    pub media_type: Option<String>,
    #[serde(default)]
    pub artifact_type: Option<String>,
    pub config: Descriptor,
    #[serde(default)]
    pub layers: Vec<Descriptor>,
    #[serde(default)]
    pub subject: Option<Descriptor>,
}

impl ImageManifest {
    /// Config and layers: every blob the manifest references.
    pub fn blobs(&self) -> impl Iterator<Item = &Descriptor> {
        std::iter::once(&self.config).chain(&self.layers)
    }
}

/// An image index (OCI) or manifest list (Docker).
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageIndex {
    #[serde(default)]
    pub media_type: Option<String>,
    pub manifests: Vec<Descriptor>,
}

/// A manifest as served by a registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    /// Media type, from the response's `Content-Type` or the document.
    pub media_type: String,
    /// Digest of [`Manifest::bytes`].
    pub digest: Digest,
    /// The exact bytes served (what the digest covers).
    pub bytes: Bytes,
}

/// Parsed view of a [`Manifest`].
#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)] // short-lived, never stored in bulk
pub enum ManifestKind {
    Index(ImageIndex),
    Image(ImageManifest),
}

impl Manifest {
    /// Wrap `bytes`, computing their sha256 digest. `content_type` is the
    /// header value if any; otherwise the media type comes from the document.
    pub fn from_bytes(bytes: Bytes, content_type: Option<&str>) -> Result<Self, OciError> {
        let digest = Digest::compute(kiti_artifact::Algorithm::Sha256, &bytes);
        let header = content_type
            .map(|c| c.split(';').next().unwrap_or("").trim().to_owned())
            .filter(|c| MANIFEST_MEDIA_TYPES.contains(&c.as_str()));
        let media_type = match header {
            Some(m) => m,
            None => sniff_media_type(&bytes)?,
        };
        Ok(Self {
            media_type,
            digest,
            bytes,
        })
    }

    pub fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    pub fn is_index(&self) -> bool {
        is_index(&self.media_type)
    }

    /// Parse according to [`Manifest::media_type`].
    pub fn parse(&self) -> Result<ManifestKind, OciError> {
        let what = || self.digest.to_string();
        if self.is_index() {
            serde_json::from_slice(&self.bytes)
                .map(ManifestKind::Index)
                .map_err(|e| OciError::invalid_manifest(what(), e))
        } else if is_image_manifest(&self.media_type) {
            serde_json::from_slice(&self.bytes)
                .map(ManifestKind::Image)
                .map_err(|e| OciError::invalid_manifest(what(), e))
        } else {
            Err(OciError::UnsupportedMediaType {
                what: what(),
                media_type: self.media_type.clone(),
            })
        }
    }

    /// This manifest as a descriptor (no platform).
    pub fn descriptor(&self) -> Descriptor {
        Descriptor {
            media_type: self.media_type.clone(),
            digest: self.digest.clone(),
            size: self.size(),
            platform: None,
            artifact_type: None,
            annotations: BTreeMap::new(),
        }
    }
}

/// Media type of a manifest document without a usable `Content-Type`:
/// its `mediaType` field, else inferred from its shape (OCI types).
fn sniff_media_type(bytes: &[u8]) -> Result<String, OciError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Probe {
        #[serde(default)]
        media_type: Option<String>,
        #[serde(default)]
        manifests: Option<serde::de::IgnoredAny>,
        #[serde(default)]
        config: Option<serde::de::IgnoredAny>,
    }
    let p: Probe =
        serde_json::from_slice(bytes).map_err(|e| OciError::invalid_manifest("document", e))?;
    match (p.media_type, p.manifests, p.config) {
        (Some(m), _, _) => Ok(m),
        (None, Some(_), _) => Ok(OCI_INDEX.to_owned()),
        (None, None, Some(_)) => Ok(OCI_MANIFEST.to_owned()),
        _ => Err(OciError::invalid_manifest(
            "document",
            "neither `mediaType`, `manifests` nor `config`",
        )),
    }
}

fn de_digest<'de, D: Deserializer<'de>>(d: D) -> Result<Digest, D::Error> {
    let s = String::deserialize(d)?;
    s.parse().map_err(serde::de::Error::custom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_parse_and_match() {
        let p: Platform = "linux/arm64/v8".parse().unwrap();
        assert_eq!(p.to_string(), "linux/arm64/v8");
        assert!(p.matches(&Platform::new("linux", "arm64", None)));
        assert!(p.matches(&Platform::new("linux", "arm64", Some("v8"))));
        let arm: Platform = "linux/arm/v7".parse().unwrap();
        assert!(!arm.matches(&Platform::new("linux", "arm", Some("v6"))));
        let any: Platform = "linux/arm".parse().unwrap();
        assert!(any.matches(&Platform::new("linux", "arm", Some("v6"))));
        assert!(!any.matches(&Platform::new("linux", "amd64", None)));
        for bad in ["linux", "linux/", "a/b/c/d", "linux/am d64"] {
            assert!(bad.parse::<Platform>().is_err(), "{bad}");
        }
    }

    #[test]
    fn media_type_from_header_or_document() {
        let doc = br#"{"schemaVersion":2,"manifests":[]}"#;
        let m = Manifest::from_bytes(Bytes::from_static(doc), None).unwrap();
        assert_eq!(m.media_type, OCI_INDEX);
        let m = Manifest::from_bytes(
            Bytes::from_static(doc),
            Some("application/vnd.docker.distribution.manifest.list.v2+json; charset=utf-8"),
        )
        .unwrap();
        assert_eq!(m.media_type, DOCKER_MANIFEST_LIST);
        assert!(matches!(m.parse().unwrap(), ManifestKind::Index(i) if i.manifests.is_empty()));
    }
}

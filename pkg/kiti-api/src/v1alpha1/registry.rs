// SPDX-License-Identifier: Apache-2.0
use std::path::PathBuf;

use kiti_core::SecretRef;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use url::Url;

/// The registry every image and artifact is mirrored into, so cluster
/// deployment works without internet access.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Registry {
    #[serde(default)]
    pub backend: RegistryBackend,
    /// Listen port for a local registry (`zot`, `harbor`).
    #[serde(default = "default_port")]
    pub port: u16,
    /// Registry URL; required for `external`, not allowed otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<Url>,
    #[serde(default = "default_username")]
    pub username: String,
    /// Generated and stored in the workspace PKI dir when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<SecretRef>,
    /// CA bundle for an `external` registry with a private CA.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_file: Option<PathBuf>,
    /// Logins for the registries images are mirrored from (private
    /// registries, authenticated Docker Hub). They take precedence over the
    /// user's container auth file (`REGISTRY_AUTH_FILE`,
    /// `$DOCKER_CONFIG/config.json`, `~/.docker/config.json`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upstream: Vec<UpstreamLogin>,
    /// `harbor` only: scan images for vulnerabilities with Trivy (one more
    /// container). Trivy scans offline: `init` puts its databases into the
    /// registry and the scanner's cache.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub trivy: bool,
    /// Trivy vulnerability database, pinned by digest
    /// (`ghcr.io/aquasecurity/trivy-db:2@sha256:…`); kiti's built-in pin
    /// when omitted. A newer digest refreshes the database at `init`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trivy_db: Option<String>,
    /// Trivy Java database (`ghcr.io/aquasecurity/trivy-java-db:1@sha256:…`),
    /// like `trivyDb`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trivy_java_db: Option<String>,
}

/// A login for one source registry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpstreamLogin {
    /// Registry name as in image references (`docker.io`, `quay.io`,
    /// `registry.corp:5000`).
    pub host: String,
    pub username: String,
    pub password: SecretRef,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            backend: RegistryBackend::default(),
            port: default_port(),
            url: None,
            username: default_username(),
            password: None,
            ca_file: None,
            upstream: Vec::new(),
            trivy: false,
            trivy_db: None,
            trivy_java_db: None,
        }
    }
}

fn default_port() -> u16 {
    9000
}

fn default_username() -> String {
    "admin".into()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RegistryBackend {
    /// Local zot registry (OCI-native, single binary). Default.
    #[default]
    Zot,
    /// Local Harbor.
    Harbor,
    /// An existing registry reachable at `url`.
    External,
}

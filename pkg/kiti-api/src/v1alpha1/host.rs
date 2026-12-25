// SPDX-License-Identifier: Apache-2.0
use std::net::IpAddr;

use kiti_core::SecretRef;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use url::Url;

/// The Day-0 host.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Host {
    /// Address nodes use to reach this host. Detected from the default
    /// route when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<IpAddr>,
    #[serde(default)]
    pub container_runtime: ContainerRuntime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<Proxy>,
    /// DNS servers pushed to nodes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dns: Vec<IpAddr>,
    /// NTP servers configured on nodes (chrony or systemd-timesyncd).
    /// Strongly recommended for multi-node clusters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ntp: Vec<String>,
    /// Bring-your-own certificate authority and registry certificate.
    #[serde(default, skip_serializing_if = "HostPki::is_empty")]
    pub pki: HostPki,
}

/// Container engine on the Day-0 host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ContainerRuntime {
    /// Use whichever of Docker or Podman answers first.
    #[default]
    Auto,
    Docker,
    Podman,
}

/// Outbound HTTP(S) proxy. Used by kiti on the Day-0 host for downloads and
/// image mirroring, and written to nodes (environment and the container
/// runtime / Kubernetes service units).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Proxy {
    /// Proxy for `http://` targets (`http://proxy.corp:3128`). No user
    /// info: put the login in `username` / `password`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<Url>,
    /// Proxy for `https://` targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub https: Option<Url>,
    /// Hosts, domains and CIDRs that bypass the proxy. Localhost, the host
    /// address, the registry, node addresses and cluster CIDRs are always
    /// added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub no_proxy: Vec<String>,
    /// Proxy login (basic auth), for both proxies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<SecretRef>,
}

/// Certificates the organisation provides instead of kiti generating them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostPki {
    /// CA imported into the workspace at `kiti init` (it must be a CA,
    /// match its key and be valid); kiti issues every certificate from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca: Option<CertKeyPair>,
    /// Server certificate of the local registry, used instead of one kiti
    /// issues. It must chain to the CA and name the Day-0 host address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry: Option<CertKeyPair>,
    /// Intermediate CA for cert-manager's `kiti-ca` `ClusterIssuer`, used
    /// instead of one kiti issues from the CA (needed when the CA allows
    /// no intermediates, path length 0). It must be a CA chaining to `ca`
    /// (directly, or through certificates that follow it in either file,
    /// e.g. the organisation's root) and be valid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<CertKeyPair>,
    /// Key algorithm of the CA kiti generates (default `ecdsa-p384`);
    /// certificates follow their CA. An existing CA keeps its algorithm
    /// until `kiti pki rotate`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub algorithm: Option<PkiAlgorithm>,
}

impl HostPki {
    pub fn is_empty(&self) -> bool {
        self.ca.is_none()
            && self.registry.is_none()
            && self.issuer.is_none()
            && self.algorithm.is_none()
    }
}

/// Key algorithm of generated keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PkiAlgorithm {
    /// ECDSA on NIST P-256 with SHA-256.
    EcdsaP256,
    /// ECDSA on NIST P-384 with SHA-384.
    EcdsaP384,
}

/// A PEM certificate file and its private key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CertKeyPair {
    /// PEM certificate, relative to the kit file.
    pub cert: std::path::PathBuf,
    /// PEM private key (PKCS#8, PKCS#1 or SEC1).
    pub key: kiti_core::SecretRef,
}

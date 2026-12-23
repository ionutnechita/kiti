// SPDX-License-Identifier: Apache-2.0
use std::net::IpAddr;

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
    /// NTP servers configured on nodes (chrony). Strongly recommended for
    /// multi-node clusters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ntp: Vec<String>,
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

/// Proxy settings, propagated to the host, nodes and containers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Proxy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<Url>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub https: Option<Url>,
    /// Hosts, domains and CIDRs that bypass the proxy. Node addresses,
    /// the host address and cluster CIDRs are always added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub no_proxy: Vec<String>,
}

// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

use kiti_core::SecretRef;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A machine that becomes a cluster node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Node {
    /// DNS-1123 label; becomes the Kubernetes node name.
    pub name: String,
    /// IPv4 or IPv6 address the Day-0 host reaches the node on.
    pub address: IpAddr,
    /// MAC of the provisioning NIC (`aa:bb:cc:dd:ee:ff`). Required for OS
    /// provisioning and for Metal3.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
    pub roles: BTreeSet<Role>,
    /// How kiti reaches the node. Required for SSH-driven providers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<Ssh>,
    /// Baseboard management controller (Metal3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bmc: Option<Bmc>,
    /// Kubernetes labels applied to the node.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
}

impl Node {
    pub fn has_role(&self, role: Role) -> bool {
        self.roles.contains(&role)
    }
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    ControlPlane,
    Etcd,
    Worker,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Ssh {
    pub user: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    /// Private key. When neither `key` nor `password` is set, the SSH agent
    /// is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<SecretRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<SecretRef>,
    /// Expected host public key (`ssh-ed25519 AAAA…`). When omitted the
    /// user's `known_hosts` must already contain the node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_key: Option<String>,
}

fn default_ssh_port() -> u16 {
    22
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Bmc {
    /// BMC endpoint, e.g. `redfish://10.0.0.10/redfish/v1/Systems/1`.
    pub address: String,
    #[serde(default)]
    pub protocol: BmcProtocol,
    pub username: String,
    pub password: SecretRef,
    /// Skip TLS verification of the BMC. Only for lab hardware.
    #[serde(default)]
    pub insecure: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BmcProtocol {
    #[default]
    Redfish,
    RedfishVirtualmedia,
    Ipmi,
}

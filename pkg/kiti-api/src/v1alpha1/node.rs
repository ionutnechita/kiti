// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::path::PathBuf;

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
    /// Login user. May be left to `spec.nodeDefaults.ssh.user`.
    #[schemars(default)]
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
    /// Bastion the connection is tunnelled through (one hop, like
    /// OpenSSH's `ProxyJump`). Both host keys are verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jump: Option<SshJump>,
}

/// A jump host: either another node of the kit (`node`), whose address and
/// `ssh` settings are used, or an explicit host (`address` and `user`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SshJump {
    /// Name of a node in `spec.nodes` that serves as the jump host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    /// Host name or IP address of the jump host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Private key; with neither `key` nor `password`, the SSH agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<SecretRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<SecretRef>,
    /// Expected host public key of the jump host. When omitted the user's
    /// `known_hosts` must already contain it (never trusted on first use).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_key: Option<String>,
}

/// `spec.nodeDefaults`: what nodes inherit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodeDefaults {
    /// Default `ssh` of every node. A node without `ssh` gets it whole; a
    /// node with `ssh` gets the fields it leaves out, where `key` and
    /// `password` count as one setting (a node setting either inherits
    /// neither) and `jump` is taken whole. `ssh: null` on a node opts out.
    /// The jump host itself (`jump.node`) does not inherit `jump`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshDefaults>,
}

/// [`Ssh`] with every field optional. Host keys are per node and have no
/// default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SshDefaults {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<SecretRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<SecretRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jump: Option<SshJump>,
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
    /// CA bundle (PEM) the BMC's HTTPS certificate chains to, relative to
    /// the kit file. Used by `kiti doctor` and handed to Ironic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_file: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BmcProtocol {
    #[default]
    Redfish,
    RedfishVirtualmedia,
    Ipmi,
    /// Dell iDRAC over Redfish (network boot).
    IdracRedfish,
    /// Dell iDRAC over Redfish, booting from virtual media.
    IdracVirtualmedia,
    /// HPE iLO 5 or newer over Redfish.
    Ilo5Redfish,
    /// Fujitsu iRMC.
    Irmc,
}

impl BmcProtocol {
    /// Whether the BMC is driven over Redfish (HTTPS, system path).
    pub fn is_redfish(self) -> bool {
        !matches!(self, Self::Ipmi | Self::Irmc)
    }

    /// The address scheme of this protocol (`redfish`, `idrac-redfish`, …).
    pub fn scheme(self) -> &'static str {
        match self {
            Self::Redfish => "redfish",
            Self::RedfishVirtualmedia => "redfish-virtualmedia",
            Self::Ipmi => "ipmi",
            Self::IdracRedfish => "idrac-redfish",
            Self::IdracVirtualmedia => "idrac-virtualmedia",
            Self::Ilo5Redfish => "ilo5-redfish",
            Self::Irmc => "irmc",
        }
    }
}

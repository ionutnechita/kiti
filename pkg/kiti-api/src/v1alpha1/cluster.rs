// SPDX-License-Identifier: Apache-2.0
use std::collections::BTreeMap;
use std::net::IpAddr;

use kiti_core::SecretRef;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use url::Url;

/// The Kubernetes cluster, selected by `provider`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "provider", rename_all = "lowercase")]
pub enum Cluster {
    /// Local cluster in containers. Development and CI.
    Kind(KindCluster),
    /// RKE2 on `spec.nodes`, installed over SSH.
    Rke2(Rke2Cluster),
    /// Upstream kubeadm on `spec.nodes`, installed over SSH.
    Kubeadm(KubeadmCluster),
    /// Cluster API with a bare-metal infrastructure provider.
    Capi(CapiCluster),
}

impl Cluster {
    pub fn provider_name(&self) -> &'static str {
        match self {
            Self::Kind(_) => "kind",
            Self::Rke2(_) => "rke2",
            Self::Kubeadm(_) => "kubeadm",
            Self::Capi(_) => "capi",
        }
    }

    /// Requested Kubernetes version, if pinned.
    pub fn version(&self) -> Option<&str> {
        match self {
            Self::Kind(c) => c.version.as_deref(),
            Self::Rke2(c) => c.version.as_deref(),
            Self::Kubeadm(c) => c.version.as_deref(),
            Self::Capi(c) => c.version.as_deref(),
        }
    }

    /// Whether `spec.nodes` are used by this provider.
    pub fn uses_nodes(&self) -> bool {
        !matches!(self, Self::Kind(_))
    }
}

/// Pod and service networks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClusterNetwork {
    #[serde(default = "default_pod_cidr")]
    pub pod_cidr: String,
    #[serde(default = "default_service_cidr")]
    pub service_cidr: String,
}

impl Default for ClusterNetwork {
    fn default() -> Self {
        Self {
            pod_cidr: default_pod_cidr(),
            service_cidr: default_service_cidr(),
        }
    }
}

fn default_pod_cidr() -> String {
    "10.42.0.0/16".into()
}

fn default_service_cidr() -> String {
    "10.43.0.0/16".into()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KindCluster {
    /// Kubernetes version (`v1.34.1`); provider default when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default = "one")]
    pub control_planes: u8,
    #[serde(default = "one")]
    pub workers: u8,
    #[serde(default)]
    pub network: ClusterNetwork,
    /// Ports published from the first control-plane container.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub port_mappings: Vec<PortMapping>,
}

fn one() -> u8 {
    1
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PortMapping {
    pub container_port: u16,
    pub host_port: u16,
    /// Defaults to `127.0.0.1`; set explicitly to expose beyond the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listen_address: Option<IpAddr>,
    #[serde(default)]
    pub protocol: Protocol,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "UPPERCASE")]
pub enum Protocol {
    #[default]
    Tcp,
    Udp,
    Sctp,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rke2Cluster {
    /// RKE2 release (`v1.34.1+rke2r1`); provider default when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default)]
    pub cni: Rke2Cni,
    #[serde(default)]
    pub network: ClusterNetwork,
    /// Join token. Generated and stored in the workspace when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<SecretRef>,
    /// Extra keys merged into every node's `/etc/rancher/rke2/config.yaml`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Rke2Cni {
    #[default]
    Canal,
    Calico,
    Cilium,
    /// No CNI; install one as a service.
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KubeadmCluster {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default)]
    pub network: ClusterNetwork,
    /// Virtual IP / load-balancer address for the API server. Required
    /// with more than one control-plane node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_plane_endpoint: Option<IpAddr>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CapiCluster {
    /// Kubernetes version of the workload cluster.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default)]
    pub network: ClusterNetwork,
    /// API server virtual IP (kube-vip).
    pub control_plane_endpoint: IpAddr,
    pub infrastructure: CapiInfrastructure,
}

/// CAPI infrastructure provider, selected by `provider`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "provider", rename_all = "lowercase")]
pub enum CapiInfrastructure {
    Metal3(Metal3),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Metal3 {
    /// OS image written to the nodes.
    pub image: OsImage,
    pub provisioning: Metal3Provisioning,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OsImage {
    pub url: Url,
    /// `sha256:<hex>`. Mandatory: images are always verified.
    pub checksum: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Metal3Provisioning {
    /// Host interface on the provisioning network.
    pub interface: String,
    /// Address Ironic listens on.
    pub address: IpAddr,
    pub range_start: IpAddr,
    pub range_end: IpAddr,
}

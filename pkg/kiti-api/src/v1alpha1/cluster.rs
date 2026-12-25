// SPDX-License-Identifier: Apache-2.0
use std::collections::BTreeMap;
use std::net::IpAddr;

use kiti_core::SecretRef;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use url::Url;

use super::ProvisioningNetwork;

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
    /// A cluster kiti did not build, reached through a kubeconfig. kiti
    /// deploys services on it and never changes or deletes the cluster.
    Existing(ExistingCluster),
    /// A cluster built and removed by an external plugin executable,
    /// pinned by SHA-256 (`doc/plugins.md`).
    Plugin(PluginCluster),
}

impl Cluster {
    pub fn provider_name(&self) -> &'static str {
        match self {
            Self::Kind(_) => "kind",
            Self::Rke2(_) => "rke2",
            Self::Kubeadm(_) => "kubeadm",
            Self::Capi(_) => "capi",
            Self::Existing(_) => "existing",
            Self::Plugin(_) => "plugin",
        }
    }

    /// Requested Kubernetes version, if pinned.
    pub fn version(&self) -> Option<&str> {
        match self {
            Self::Kind(c) => c.version.as_deref(),
            Self::Rke2(c) => c.version.as_deref(),
            Self::Kubeadm(c) => c.version.as_deref(),
            Self::Capi(c) => c.version.as_deref(),
            Self::Existing(c) => c.version.as_deref(),
            Self::Plugin(c) => c.version.as_deref(),
        }
    }

    /// Whether `spec.nodes` are used by this provider (a plugin may or
    /// may not use them: it gets the kit).
    pub fn uses_nodes(&self) -> bool {
        !matches!(self, Self::Kind(_) | Self::Existing(_) | Self::Plugin(_))
    }
}

/// A cluster built elsewhere. `kiti cluster build` checks that it answers
/// (and runs `version`, when set) and records it; `kiti cluster remove`
/// only forgets it. Its nodes pull from wherever they are configured to:
/// for an offline cluster, point their container runtime at the Day-0
/// registry yourself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExistingCluster {
    /// The kubeconfig, read on every use (`{file: ~/.kube/edge.yaml}`,
    /// `{env: EDGE_KUBECONFIG}`). Certificates must be embedded
    /// (`*-data`) or referenced by absolute path.
    pub kubeconfig: SecretRef,
    /// Context to use; the kubeconfig's `current-context` when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// Expected Kubernetes version (`v1.34.1`); `kiti cluster build` fails
    /// when the server reports another one (a `+suffix` is ignored).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// A cluster provider outside kiti: an executable speaking the plugin
/// protocol that provides `<namespace>.build` and `<namespace>.remove`.
/// `kiti cluster build`, `join` and `remove` call them (with the kit, its
/// secrets as references); kiti stores the admin kubeconfig `build`
/// returns, and `cluster kubeconfig`, `status` and services use it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginCluster {
    /// The executable, relative to the kit file's directory. Never looked
    /// up in `PATH`.
    pub path: std::path::PathBuf,
    /// Its SHA-256 (64 hex digits), checked before every start.
    pub sha256: String,
    /// Namespace of its plugins (`acme` for `acme.build`, `acme.remove`).
    pub namespace: String,
    /// Expected Kubernetes version, passed on in the kit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Settings for the plugin, passed as its input's `config`. Put
    /// secrets in references the plugin resolves itself.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, serde_json::Value>,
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
    /// Ports published from the first control-plane container, which is
    /// labelled `ingress-ready=true` (where the catalog ingress runs).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub port_mappings: Vec<PortMapping>,
    /// Extra `KubeletConfiguration` fields for every node, merged over the
    /// extensions' (`cpuManager`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub kubelet: BTreeMap<String, serde_json::Value>,
    /// Kubernetes feature gates for every component (`InPlacePodVerticalScaling: true`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub feature_gates: BTreeMap<String, bool>,
    /// API server `--runtime-config` entries (`api/alpha: "true"`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub runtime_config: BTreeMap<String, String>,
    /// Labels for every node, added to kiti's (`ingress-ready` is kiti's).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub node_labels: BTreeMap<String, String>,
    /// Host directories or files mounted into every node, after kiti's
    /// registry mount. Paths are absolute; the workspace state directory
    /// (and any directory holding it) cannot be mounted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_mounts: Vec<KindMount>,
    /// kubeadm configuration patches (YAML documents), applied after
    /// kiti's. Use `kubelet` and `network` for the kubelet configuration
    /// and the cluster networks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kubeadm_config_patches: Vec<String>,
    /// containerd configuration patches (TOML), applied after kiti's.
    /// Registries are kiti's (`spec.registry`) and cannot be patched.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub containerd_config_patches: Vec<String>,
}

/// A host path mounted into every KIND node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KindMount {
    /// Absolute path on the host.
    pub host_path: std::path::PathBuf,
    /// Absolute path in the node container.
    pub container_path: std::path::PathBuf,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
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
    /// RKE2 release (`v1.35.12+rke2r1`), one of those pinned by kiti; the
    /// newest when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default)]
    pub cni: Rke2Cni,
    #[serde(default)]
    pub network: ClusterNetwork,
    /// Join token. Generated and stored in the workspace when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<SecretRef>,
    /// Extra keys for every node's `/etc/rancher/rke2/config.yaml`, merged
    /// over kiti's: lists are appended, other values replace kiti's.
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
    /// Kubernetes release (`v1.35.12`), one of those pinned by kiti;
    /// the newest when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default)]
    pub network: ClusterNetwork,
    /// Virtual IP / load-balancer address for the API server. Required
    /// with more than one control-plane node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_plane_endpoint: Option<IpAddr>,
    #[serde(default)]
    pub cni: KubeadmCni,
    /// Bootstrap token nodes join with (`abcdef.0123456789abcdef`).
    /// Generated and stored in the workspace when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<SecretRef>,
    /// Extra `KubeletConfiguration` fields (`failSwapOn: false`, …),
    /// merged into the generated configuration.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub kubelet: BTreeMap<String, serde_json::Value>,
    /// Extra `KubeProxyConfiguration` fields, merged likewise.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub kube_proxy: BTreeMap<String, serde_json::Value>,
    /// kubeadm preflight checks to ignore (`Swap`, `SystemVerification`,
    /// …). Meant for test beds, not production nodes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore_preflight_errors: Vec<String>,
    /// Turn swap off on every node, persistently: swap entries in
    /// `/etc/fstab` are commented out and swap units masked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disable_swap: bool,
}

/// Pod network installed by kiti after `kubeadm init`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum KubeadmCni {
    /// Flannel (VXLAN), with the kit's pod CIDR.
    #[default]
    Flannel,
    /// No CNI; install one as a service. Nodes stay `NotReady` until then.
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CapiCluster {
    /// RKE2 release of the workload cluster (`v1.35.12+rke2r1`), one of
    /// those pinned by kiti; the newest when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default)]
    pub cni: Rke2Cni,
    #[serde(default)]
    pub network: ClusterNetwork,
    /// API server virtual IP (kube-vip), on the nodes' network.
    pub control_plane_endpoint: IpAddr,
    pub infrastructure: CapiInfrastructure,
    /// Long-lived management cluster for the Cluster API providers and
    /// the cluster's objects. A local KIND cluster (`<kit>-mgmt`) when
    /// omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub management: Option<Box<CapiManagement>>,
}

/// An existing management cluster. kiti installs its pinned providers in
/// it and applies the cluster's objects; `kiti cluster remove` deletes
/// those objects (and so the workload cluster) but never the management
/// cluster or its providers. It must reach the Day-0 host (Ironic and its
/// HTTP server); its nodes pull from wherever they are configured to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CapiManagement {
    /// The kubeconfig, read on every use (`{file: ~/.kube/mgmt.yaml}`).
    /// Certificates must be embedded (`*-data`) or referenced by absolute
    /// path.
    pub kubeconfig: SecretRef,
    /// Context to use; the kubeconfig's `current-context` when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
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
    /// OS image written to the nodes. It needs cloud-init (config drive),
    /// `curl` and `sha256sum`.
    /// QCOW2 images are converted to raw before they are served, so the
    /// deploy ramdisk streams them to disk.
    pub image: OsImage,
    #[serde(default)]
    pub boot_mode: BootMode,
    /// Disk the image is written to on every node (`/dev/vda`); the Bare
    /// Metal Operator's default is `/dev/sda`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_device: Option<String>,
    /// Network Ironic boots the machines on (DHCP, deploy ramdisk, images).
    pub provisioning: ProvisioningNetwork,
    /// Static addressing of each node's `address` (in the provisioning
    /// network) on its `mac` interface.
    #[serde(default)]
    pub node_network: NodeNetwork,
}

/// Firmware boot mode of the machines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BootMode {
    #[default]
    Uefi,
    UefiSecureBoot,
    Legacy,
}

/// The network configuration written to each node: `address` with the
/// provisioning network's prefix on the interface with the node's `mac`, a
/// default route and DNS servers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodeNetwork {
    /// Default gateway; the provisioning network's `gateway`, else its
    /// `address` (the Day-0 host), when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<IpAddr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dns: Vec<IpAddr>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OsImage {
    pub url: Url,
    /// `sha256:<hex>`. Mandatory: images are always verified.
    pub checksum: String,
}

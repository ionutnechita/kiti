// SPDX-License-Identifier: Apache-2.0
use std::collections::BTreeMap;
use std::net::IpAddr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Optional node-level features. Each is typed; unknown keys are errors.
/// Extensions that need cluster software (operators, device plugins)
/// bring their catalog services with them: see `doc/services.md`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Extensions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_manager: Option<CpuManager>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sriov: Option<Sriov>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu: Option<Gpu>,
    /// Node Feature Discovery: hardware labels on every node
    /// (`feature.node.kubernetes.io/…`). Implied by `gpu` and `sriov`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_feature_discovery: Option<NodeFeatureDiscovery>,
}

impl Extensions {
    /// `KubeletConfiguration` fields the extensions need (empty when none).
    /// Merge them under the kit's own kubelet settings.
    pub fn kubelet_config(&self) -> Map<String, Value> {
        self.cpu_manager
            .as_ref()
            .map(CpuManager::kubelet_config)
            .unwrap_or_default()
    }

    /// The same settings as kubelet flags without the leading `--`
    /// (`cpu-manager-policy=static`), as RKE2's `kubelet-arg` takes them.
    pub fn kubelet_args(&self) -> Vec<String> {
        self.cpu_manager
            .as_ref()
            .map(CpuManager::kubelet_args)
            .unwrap_or_default()
    }
}

/// Kubelet CPU manager, resource reservations and topology manager.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CpuManager {
    #[serde(default)]
    pub policy: CpuManagerPolicy,
    /// CPUs reserved for system daemons, e.g. `0-1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserved_cpus: Option<String>,
    /// Resources reserved for Kubernetes daemons (`cpu: 500m`,
    /// `memory: 1Gi`, `ephemeral-storage`, `pid`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub kube_reserved: BTreeMap<String, String>,
    /// Resources reserved for the OS daemons; same keys.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub system_reserved: BTreeMap<String, String>,
    /// Static policy options (`full-pcpus-only: "true"`, …).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub policy_options: BTreeMap<String, String>,
    /// Topology manager policy; the kubelet's default (`none`) when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topology_manager_policy: Option<TopologyManagerPolicy>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TopologyManagerPolicy {
    None,
    BestEffort,
    Restricted,
    SingleNumaNode,
}

impl TopologyManagerPolicy {
    /// The kubelet's spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::BestEffort => "best-effort",
            Self::Restricted => "restricted",
            Self::SingleNumaNode => "single-numa-node",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum CpuManagerPolicy {
    None,
    #[default]
    Static,
}

impl CpuManagerPolicy {
    /// The kubelet's spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Static => "static",
        }
    }
}

impl CpuManager {
    /// `cpuManagerPolicy`, `reservedSystemCPUs`, `kubeReserved`,
    /// `systemReserved`, `cpuManagerPolicyOptions` and
    /// `topologyManagerPolicy`.
    pub fn kubelet_config(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("cpuManagerPolicy".into(), json!(self.policy.as_str()));
        if let Some(cpus) = &self.reserved_cpus {
            m.insert("reservedSystemCPUs".into(), json!(cpus));
        }
        for (key, map) in [
            ("kubeReserved", &self.kube_reserved),
            ("systemReserved", &self.system_reserved),
            ("cpuManagerPolicyOptions", &self.policy_options),
        ] {
            if !map.is_empty() {
                m.insert(key.into(), json!(map));
            }
        }
        if let Some(p) = self.topology_manager_policy {
            m.insert("topologyManagerPolicy".into(), json!(p.as_str()));
        }
        m
    }

    /// The same as flags: `cpu-manager-policy=…`, `reserved-cpus=…`,
    /// `kube-reserved=cpu=500m,memory=1Gi`, …
    pub fn kubelet_args(&self) -> Vec<String> {
        let mut v = vec![format!("cpu-manager-policy={}", self.policy.as_str())];
        if let Some(cpus) = &self.reserved_cpus {
            v.push(format!("reserved-cpus={cpus}"));
        }
        for (flag, map) in [
            ("kube-reserved", &self.kube_reserved),
            ("system-reserved", &self.system_reserved),
            ("cpu-manager-policy-options", &self.policy_options),
        ] {
            if !map.is_empty() {
                let pairs: Vec<String> = map.iter().map(|(k, x)| format!("{k}={x}")).collect();
                v.push(format!("{flag}={}", pairs.join(",")));
            }
        }
        if let Some(p) = self.topology_manager_policy {
            v.push(format!("topology-manager-policy={}", p.as_str()));
        }
        v
    }
}

/// SR-IOV virtual functions, configured through the SR-IOV Network Operator
/// (which also creates the VFs: no node scripts). Secondary pod networks
/// go through Multus.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Sriov {
    pub policies: Vec<SriovPolicy>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub networks: Vec<SriovNetwork>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SriovPolicy {
    /// `SriovNetworkNodePolicy` name (DNS-1123 label).
    pub name: String,
    /// Extended resource name advertised to the scheduler, as
    /// `openshift.io/<resourceName>` (letters, digits, `_`).
    pub resource_name: String,
    pub num_vfs: u16,
    pub nic_selector: NicSelector,
    #[serde(default)]
    pub device_type: SriovDeviceType,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NicSelector {
    /// PCI vendor id, e.g. `8086`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    /// PCI device id of the physical function.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    /// Physical function interface names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pf_names: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SriovDeviceType {
    #[default]
    Netdevice,
    VfioPci,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SriovNetwork {
    /// Network (`NetworkAttachmentDefinition`) name, DNS-1123 label.
    pub name: String,
    /// Namespace the network is offered in; must exist.
    pub namespace: String,
    /// Must match a policy `resourceName`.
    pub resource_name: String,
    /// IP address management; none (addresses set by the pods) when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ipam: Option<SriovIpam>,
    /// VLAN id of the VFs (1–4094); untagged when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vlan: Option<u16>,
    /// Priority (0–7) in the VLAN tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vlan_qos: Option<u8>,
    /// MAC spoof checking on the VFs; the driver's default when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spoof_chk: Option<bool>,
    /// Trusted VFs (may change their MAC, enter promiscuous mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_state: Option<SriovLinkState>,
    /// CNI runtime capabilities the pods may request (`mac`, `ips`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<SriovCapability>,
}

/// IP address management of an SR-IOV network, by `type`: `host-local`
/// (per-node range), `whereabouts` (cluster-wide, needs the whereabouts
/// CNI) or `raw` (any CNI IPAM object in `config`, passed as is).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum SriovIpam {
    HostLocal(HostLocalIpam),
    Whereabouts(WhereaboutsIpam),
    Raw(RawIpam),
}

/// A CNI IPAM configuration, e.g. `{type: static, addresses: […]}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RawIpam {
    pub config: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostLocalIpam {
    /// `10.56.217.0/24`.
    pub subnet: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_start: Option<IpAddr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_end: Option<IpAddr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<IpAddr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<IpamRoute>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WhereaboutsIpam {
    /// `10.56.217.0/24`, or a sub-range `10.56.217.100-10.56.217.200/24`.
    pub range: String,
    /// CIDRs inside `range` never handed out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<IpAddr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<IpamRoute>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IpamRoute {
    /// Destination CIDR (`0.0.0.0/0`).
    pub dst: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gw: Option<IpAddr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SriovLinkState {
    /// Follows the physical function.
    Auto,
    Enable,
    Disable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SriovCapability {
    Mac,
    Ips,
}

/// GPU device plugins.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Gpu {
    /// Intel GPUs, through the Intel device plugins operator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intel: Option<IntelGpu>,
}

/// The Intel GPU device plugin (`gpu.intel.com/i915`, `gpu.intel.com/xe`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IntelGpu {
    /// Containers that may share one GPU.
    #[serde(default = "one")]
    pub shared_dev_num: u16,
    /// Also advertise the `…_monitoring` resource (all GPUs, for metrics).
    #[serde(default)]
    pub enable_monitoring: bool,
    /// Nodes that run the plugin. Default: nodes Node Feature Discovery
    /// labels `intel.feature.node.kubernetes.io/gpu=true`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub node_selector: BTreeMap<String, String>,
    /// Let the plugin's resource manager place shared GPUs by memory and
    /// millicores (needs the GPU Aware Scheduling extender). Node Feature
    /// Discovery then publishes the `gpu.intel.com/` resource labels.
    #[serde(default)]
    pub resource_manager: bool,
}

impl Default for IntelGpu {
    fn default() -> Self {
        Self {
            shared_dev_num: 1,
            enable_monitoring: false,
            node_selector: BTreeMap::new(),
            resource_manager: false,
        }
    }
}

fn one() -> u16 {
    1
}

/// Node Feature Discovery with its default sources.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodeFeatureDiscovery {
    /// Label nodes running a real-time kernel (`PREEMPT_RT`, or `-rt` in
    /// the release) `kiti.dev/rt-kernel=true`.
    #[serde(default = "yes")]
    pub rt_kernel: bool,
}

impl Default for NodeFeatureDiscovery {
    fn default() -> Self {
        Self { rt_kernel: true }
    }
}

fn yes() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_manager_kubelet_settings() {
        let ext: Extensions = serde_json::from_value(json!({
            "cpuManager": {"policy": "static", "reservedCpus": "0-1"},
        }))
        .unwrap();
        assert_eq!(
            Value::Object(ext.kubelet_config()),
            json!({"cpuManagerPolicy": "static", "reservedSystemCPUs": "0-1"})
        );
        assert_eq!(
            ext.kubelet_args(),
            ["cpu-manager-policy=static", "reserved-cpus=0-1"]
        );
        let none = Extensions::default();
        assert!(none.kubelet_config().is_empty() && none.kubelet_args().is_empty());
    }

    #[test]
    fn cpu_manager_reservations_and_topology() {
        let ext: Extensions = serde_json::from_value(json!({"cpuManager": {
            "reservedCpus": "0",
            "kubeReserved": {"cpu": "500m", "memory": "1Gi"},
            "systemReserved": {"memory": "512Mi"},
            "policyOptions": {"full-pcpus-only": "true"},
            "topologyManagerPolicy": "single-numa-node",
        }}))
        .unwrap();
        assert_eq!(
            Value::Object(ext.kubelet_config()),
            json!({
                "cpuManagerPolicy": "static",
                "reservedSystemCPUs": "0",
                "kubeReserved": {"cpu": "500m", "memory": "1Gi"},
                "systemReserved": {"memory": "512Mi"},
                "cpuManagerPolicyOptions": {"full-pcpus-only": "true"},
                "topologyManagerPolicy": "single-numa-node",
            })
        );
        assert_eq!(
            ext.kubelet_args(),
            [
                "cpu-manager-policy=static",
                "reserved-cpus=0",
                "kube-reserved=cpu=500m,memory=1Gi",
                "system-reserved=memory=512Mi",
                "cpu-manager-policy-options=full-pcpus-only=true",
                "topology-manager-policy=single-numa-node",
            ]
        );
    }

    #[test]
    fn gpu_and_nfd_parse() {
        let ext: Extensions = serde_json::from_value(json!({
            "gpu": {"intel": {}}, "nodeFeatureDiscovery": {},
        }))
        .unwrap();
        assert_eq!(ext.gpu.unwrap().intel.unwrap(), IntelGpu::default());
        assert!(ext.node_feature_discovery.unwrap().rt_kernel);
        assert!(
            serde_json::from_value::<Extensions>(json!({"nodeFeatureDiscovery": {"x": 1}}))
                .is_err()
        );
    }
}

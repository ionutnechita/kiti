// SPDX-License-Identifier: Apache-2.0
use std::collections::BTreeMap;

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

/// Kubelet CPU manager.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CpuManager {
    #[serde(default)]
    pub policy: CpuManagerPolicy,
    /// CPUs reserved for system daemons, e.g. `0-1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserved_cpus: Option<String>,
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
    /// `cpuManagerPolicy` and `reservedSystemCPUs`.
    pub fn kubelet_config(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("cpuManagerPolicy".into(), json!(self.policy.as_str()));
        if let Some(cpus) = &self.reserved_cpus {
            m.insert("reservedSystemCPUs".into(), json!(cpus));
        }
        m
    }

    /// `cpu-manager-policy=…` and `reserved-cpus=…`.
    pub fn kubelet_args(&self) -> Vec<String> {
        let mut v = vec![format!("cpu-manager-policy={}", self.policy.as_str())];
        if let Some(cpus) = &self.reserved_cpus {
            v.push(format!("reserved-cpus={cpus}"));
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
}

impl Default for IntelGpu {
    fn default() -> Self {
        Self {
            shared_dev_num: 1,
            enable_monitoring: false,
            node_selector: BTreeMap::new(),
        }
    }
}

fn one() -> u16 {
    1
}

/// Node Feature Discovery with its default sources; no settings yet.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NodeFeatureDiscovery {}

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
    fn gpu_and_nfd_parse() {
        let ext: Extensions = serde_json::from_value(json!({
            "gpu": {"intel": {}}, "nodeFeatureDiscovery": {},
        }))
        .unwrap();
        assert_eq!(ext.gpu.unwrap().intel.unwrap(), IntelGpu::default());
        assert!(ext.node_feature_discovery.is_some());
        assert!(
            serde_json::from_value::<Extensions>(json!({"nodeFeatureDiscovery": {"x": 1}}))
                .is_err()
        );
    }
}

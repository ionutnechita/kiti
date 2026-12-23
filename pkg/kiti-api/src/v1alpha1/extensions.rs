// SPDX-License-Identifier: Apache-2.0
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Optional node-level features. Each is typed; unknown keys are errors.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Extensions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_manager: Option<CpuManager>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sriov: Option<Sriov>,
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

/// SR-IOV virtual functions, configured through the SR-IOV Network Operator.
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
    pub name: String,
    /// Extended resource name advertised to the scheduler.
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
    pub name: String,
    pub namespace: String,
    /// Must match a policy `resourceName`.
    pub resource_name: String,
}

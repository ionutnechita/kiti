// SPDX-License-Identifier: Apache-2.0
use std::net::IpAddr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Bare-metal OS provisioning, selected by `provider`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "provider", rename_all = "lowercase")]
pub enum Os {
    /// PXE provisioning with Edge Software Provisioner.
    Esp(Esp),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Esp {
    /// Distribution profile, e.g. `ubuntu-24.04`.
    pub distro: String,
    /// DHCP/PXE network served from the Day-0 host.
    pub network: PxeNetwork,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PxeNetwork {
    /// Host interface PXE is served on.
    pub interface: String,
    pub range_start: IpAddr,
    pub range_end: IpAddr,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<IpAddr>,
}

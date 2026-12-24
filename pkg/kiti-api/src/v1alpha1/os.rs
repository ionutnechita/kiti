// SPDX-License-Identifier: Apache-2.0
use std::net::IpAddr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::OsImage;

/// Bare-metal OS provisioning, selected by `provider`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "provider", rename_all = "lowercase")]
pub enum Os {
    /// Network boot from the Day-0 host; `image` is written to each node's
    /// disk, then the cluster provider takes over over SSH.
    Pxe(Pxe),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Pxe {
    /// OS image written to the nodes.
    pub image: OsImage,
    pub network: ProvisioningNetwork,
}

/// Network the Day-0 host serves DHCP and network boot on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProvisioningNetwork {
    /// Host interface on the provisioning network.
    pub interface: String,
    /// Day-0 host address on that interface.
    pub address: IpAddr,
    /// DHCP range handed to booting machines.
    pub range_start: IpAddr,
    pub range_end: IpAddr,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<IpAddr>,
    /// Prefix length of the network (default 24 for IPv4, 64 for IPv6).
    /// Provisioned nodes get their `address` with it on the provisioning NIC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix_length: Option<u8>,
}

impl ProvisioningNetwork {
    /// [`Self::prefix_length`] or the family default.
    pub fn prefix(&self) -> u8 {
        self.prefix_length
            .unwrap_or(if self.address.is_ipv4() { 24 } else { 64 })
    }

    /// Whether `addr` lies in this network.
    pub fn contains(&self, addr: IpAddr) -> bool {
        let p = u32::from(self.prefix());
        match (self.address, addr) {
            (IpAddr::V4(n), IpAddr::V4(a)) if p <= 32 => {
                let mask = u32::MAX.checked_shl(32 - p).unwrap_or(0);
                u32::from(n) & mask == u32::from(a) & mask
            }
            (IpAddr::V6(n), IpAddr::V6(a)) if p <= 128 => {
                let mask = u128::MAX.checked_shl(128 - p).unwrap_or(0);
                u128::from(n) & mask == u128::from(a) & mask
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(addr: &str, prefix: Option<u8>) -> ProvisioningNetwork {
        ProvisioningNetwork {
            interface: "p".into(),
            address: addr.parse().unwrap(),
            range_start: addr.parse().unwrap(),
            range_end: addr.parse().unwrap(),
            gateway: None,
            prefix_length: prefix,
        }
    }

    #[test]
    fn membership() {
        let n = net("172.30.61.1", None);
        assert_eq!(n.prefix(), 24);
        assert!(n.contains("172.30.61.11".parse().unwrap()));
        assert!(!n.contains("172.30.62.11".parse().unwrap()));
        assert!(!n.contains("fd00::1".parse().unwrap()));
        assert!(net("10.1.2.3", Some(8)).contains("10.200.0.1".parse().unwrap()));
        assert!(net("10.1.2.3", Some(0)).contains("192.168.0.1".parse().unwrap()));
        assert!(!net("10.1.2.3", Some(40)).contains("10.1.2.3".parse().unwrap()));
        let v6 = net("fd00:1::1", None);
        assert_eq!(v6.prefix(), 64);
        assert!(v6.contains("fd00:1::99".parse().unwrap()));
        assert!(!v6.contains("fd00:2::1".parse().unwrap()));
    }
}

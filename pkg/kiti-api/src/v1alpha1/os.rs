// SPDX-License-Identifier: Apache-2.0
use std::collections::BTreeMap;
use std::net::IpAddr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{BootMode, OsImage};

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
    /// Per-node image overrides, by node name: these nodes get their own
    /// image instead of `image`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub node_images: BTreeMap<String, OsImage>,
    pub network: ProvisioningNetwork,
    /// Firmware boot mode of the machines.
    #[serde(default)]
    pub boot_mode: BootMode,
    /// Disk the image is written to (`/dev/sda`); Ironic picks the
    /// smallest disk of at least 4 GiB when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_device: Option<String>,
    /// Packages cloud-init installs at first boot. Needs a package
    /// repository the nodes can reach, or `packageMirror`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<String>,
    /// Serve `packages` and their dependencies to the nodes from the
    /// Day-0 host (Ubuntu 24.04 images): the nodes need no other package
    /// repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_mirror: Option<PackageMirror>,
    /// Kernel command-line arguments added to the installed OS
    /// (`isolcpus=2-3`, `hugepagesz=1G`). kiti adds them over SSH after
    /// the first boot and reboots the node once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kernel_args: Vec<String>,
    /// Extra cloud-config merged into kiti's: lists (`runcmd`,
    /// `write_files`, `bootcmd`, `packages`, …) are appended, other keys
    /// added. Keys kiti owns (users, SSH keys, host name) are refused.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub user_data: BTreeMap<String, serde_json::Value>,
}

impl Pxe {
    /// The image written to node `name`: its entry in `nodeImages`, else
    /// `image`.
    pub fn image_for(&self, name: &str) -> &OsImage {
        self.node_images.get(name).unwrap_or(&self.image)
    }
}

/// A partial Ubuntu archive on the Day-0 host: the archive's own signed
/// indices and only the packages the nodes need, so `apt` on the nodes
/// verifies the archive signature itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackageMirror {
    /// Ubuntu archive snapshot (`snapshot.ubuntu.com`) the packages come
    /// from, as `YYYYMMDDTHHMMSSZ` (default
    /// [`DEFAULT_PACKAGE_SNAPSHOT`]). Pick one close to the image's
    /// build date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
}

/// Default of [`PackageMirror::snapshot`]: the date of the Ubuntu 24.04
/// cloud image the documentation uses.
pub const DEFAULT_PACKAGE_SNAPSHOT: &str = "20261213T000000Z";

impl PackageMirror {
    /// [`Self::snapshot`] or its default.
    pub fn snapshot(&self) -> &str {
        self.snapshot.as_deref().unwrap_or(DEFAULT_PACKAGE_SNAPSHOT)
    }
}

/// Whether `s` is an archive snapshot id (`YYYYMMDDTHHMMSSZ`).
pub fn valid_snapshot(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 16
        && b[8] == b'T'
        && b[15] == b'Z'
        && b[..8].iter().chain(&b[9..15]).all(u8::is_ascii_digit)
}

/// Whether `s` is a Debian package name, optionally with `=<version>`
/// (`jq`, `libc6=2.39-0ubuntu8.13`).
pub fn valid_package_spec(s: &str) -> bool {
    let (name, version) = match s.split_once('=') {
        Some((n, v)) => (n, Some(v)),
        None => (s, None),
    };
    let name_ok = name.len() >= 2
        && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"+.-".contains(&b));
    let version_ok = version.is_none_or(|v| {
        v.starts_with(|c: char| c.is_ascii_digit())
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".+~:-".contains(&b))
    });
    name_ok && version_ok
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
    /// Port of the Ironic API (HTTPS) and the OS images it serves
    /// (default 6385).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ironic_api_port: Option<u16>,
    /// Port of the plain-HTTP server network boot fetches from (default
    /// 6180).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ironic_http_port: Option<u16>,
}

/// Default of [`ProvisioningNetwork::ironic_api_port`].
pub const DEFAULT_IRONIC_API_PORT: u16 = 6385;
/// Default of [`ProvisioningNetwork::ironic_http_port`].
pub const DEFAULT_IRONIC_HTTP_PORT: u16 = 6180;

impl ProvisioningNetwork {
    /// [`Self::ironic_api_port`] or its default.
    pub fn api_port(&self) -> u16 {
        self.ironic_api_port.unwrap_or(DEFAULT_IRONIC_API_PORT)
    }

    /// [`Self::ironic_http_port`] or its default.
    pub fn http_port(&self) -> u16 {
        self.ironic_http_port.unwrap_or(DEFAULT_IRONIC_HTTP_PORT)
    }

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
            ironic_api_port: None,
            ironic_http_port: None,
        }
    }

    #[test]
    fn package_mirror_values() {
        assert!(valid_snapshot("20261213T000000Z"));
        for bad in [
            "20261213",
            "20261213T000000",
            "2026121xT000000Z",
            "20261213t000000z",
        ] {
            assert!(!valid_snapshot(bad), "{bad}");
        }
        assert_eq!(
            PackageMirror::default().snapshot(),
            DEFAULT_PACKAGE_SNAPSHOT
        );
        for ok in [
            "jq",
            "g++",
            "libc6=2.39-0ubuntu8.13",
            "lib2geom1.2.0t64",
            "x11-utils",
        ] {
            assert!(valid_package_spec(ok), "{ok}");
        }
        for bad in [
            "", "j", "-o", "Jq", "jq=", "jq=a1", "jq/noble", "jq x", "jq;id",
        ] {
            assert!(!valid_package_spec(bad), "{bad}");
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

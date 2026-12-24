// SPDX-License-Identifier: Apache-2.0
//! What a provisioned node is told at first boot (pure): the config drive
//! (cloud-init user data, network data, metadata) and the Ironic node.

use std::net::IpAddr;

use kiti_api::v1alpha1::{Node, ProvisioningNetwork};
use kiti_ironic::DriverConfig;
use serde_json::{Value, json};

/// Login users kiti creates: a conservative POSIX name.
pub fn valid_user(u: &str) -> bool {
    let mut b = u.bytes();
    b.next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == b'_')
        && u.len() <= 32
        && b.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
}

/// Host key pair kiti generated for the node (OpenSSH formats).
#[derive(Clone)]
pub struct HostKey {
    pub private_openssh: String,
    /// `ssh-ed25519 AAAA… comment`.
    pub public_openssh: String,
}

impl std::fmt::Debug for HostKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostKey")
            .field("public_openssh", &self.public_openssh)
            .finish_non_exhaustive()
    }
}

/// cloud-init user data: the login user with the node's SSH key and
/// passwordless sudo, no password logins, and exactly kiti's host key.
///
/// Rendered as JSON after the `#cloud-config` line (YAML is a superset),
/// so every value is escaped by construction. With `ssh_keys` set,
/// cloud-init generates no host keys of its own (and its schema rejects an
/// empty `ssh_genkeytypes`).
pub fn user_data(hostname: &str, user: &str, authorized_key: &str, host_key: &HostKey) -> String {
    let doc = json!({
        "hostname": hostname,
        "preserve_hostname": false,
        "users": [{
            "name": user,
            "shell": "/bin/bash",
            "lock_passwd": true,
            "sudo": "ALL=(ALL) NOPASSWD:ALL",
            "ssh_authorized_keys": [authorized_key],
        }],
        "disable_root": true,
        "ssh_pwauth": false,
        "ssh_deletekeys": true,
        "ssh_keys": {
            "ed25519_private": host_key.private_openssh,
            "ed25519_public": host_key.public_openssh,
        },
    });
    format!("#cloud-config\n{doc:#}\n")
}

fn mask(addr: IpAddr, prefix: u8) -> String {
    let p = u32::from(prefix);
    match addr {
        IpAddr::V4(_) => {
            std::net::Ipv4Addr::from(u32::MAX.checked_shl(32 - p.min(32)).unwrap_or(0)).to_string()
        }
        IpAddr::V6(_) => {
            std::net::Ipv6Addr::from(u128::MAX.checked_shl(128 - p.min(128)).unwrap_or(0))
                .to_string()
        }
    }
}

/// `network_data.json`: the node's `address` on its provisioning NIC
/// (matched by MAC), the network's gateway as default route, the kit's
/// DNS servers.
pub fn network_data(node: &Node, mac: &str, net: &ProvisioningNetwork, dns: &[IpAddr]) -> Value {
    let v4 = node.address.is_ipv4();
    let mut network = json!({
        "id": "provisioning",
        "type": if v4 { "ipv4" } else { "ipv6" },
        "link": "prov0",
        "ip_address": node.address.to_string(),
        "netmask": mask(node.address, net.prefix()),
        "routes": [],
    });
    if let Some(gw) = net.gateway.filter(|g| g.is_ipv4() == v4) {
        let any = if v4 { "0.0.0.0" } else { "::" };
        network["routes"] = json!([{ "network": any, "netmask": any, "gateway": gw.to_string() }]);
    }
    json!({
        "links": [{ "id": "prov0", "type": "phy", "ethernet_mac_address": mac.to_ascii_lowercase() }],
        "networks": [network],
        "services": dns.iter().map(|d| json!({ "type": "dns", "address": d.to_string() })).collect::<Vec<_>>(),
    })
}

/// The Ironic config drive (Ironic renders it into an ISO).
pub fn config_drive(uuid: &str, node: &Node, user_data: &str, network_data: &Value) -> Value {
    json!({
        "meta_data": { "uuid": uuid, "hostname": node.name, "name": node.name },
        "user_data": user_data,
        "network_data": network_data,
    })
}

/// Ironic node document for enrollment.
pub fn ironic_node(node: &Node, cfg: &DriverConfig, cpu_arch: &str) -> Value {
    json!({
        "name": node.name,
        "driver": cfg.driver,
        "boot_interface": cfg.boot_interface,
        "deploy_interface": "direct",
        "driver_info": cfg.driver_info,
        "properties": { "cpu_arch": cpu_arch },
        "extra": { "kiti": true },
    })
}

/// JSON patch setting the image to deploy.
pub fn instance_info(image_url: &str, sha256: &str) -> Value {
    json!([{ "op": "add", "path": "/instance_info", "value": {
        "image_source": image_url,
        "image_os_hash_algo": "sha256",
        "image_os_hash_value": sha256,
        "image_disk_format": "raw",
    }}])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node() -> Node {
        serde_json::from_value(json!({
            "name": "bm-1", "address": "172.30.61.11", "mac": "52:54:00:30:3D:01",
            "roles": ["control-plane"], "ssh": { "user": "kiti" }
        }))
        .unwrap()
    }

    fn net() -> ProvisioningNetwork {
        serde_json::from_value(json!({
            "interface": "br", "address": "172.30.61.1", "gateway": "172.30.61.1",
            "rangeStart": "172.30.61.100", "rangeEnd": "172.30.61.199"
        }))
        .unwrap()
    }

    #[test]
    fn users() {
        assert!(valid_user("kiti"));
        assert!(valid_user("_svc-1"));
        assert!(!valid_user("Root"));
        assert!(!valid_user("a b"));
        assert!(!valid_user("1abc"));
        assert!(!valid_user(""));
    }

    #[test]
    fn user_data_pins_host_key_and_escapes() {
        let hk = HostKey {
            private_openssh:
                "-----BEGIN OPENSSH PRIVATE KEY-----\nAAA\n-----END OPENSSH PRIVATE KEY-----\n"
                    .into(),
            public_openssh: "ssh-ed25519 AAAAC3 bm-1".into(),
        };
        let ud = user_data("bm-1", "kiti", "ssh-ed25519 AAAAkey \"quoted\" me", &hk);
        let (head, body) = ud.split_once('\n').unwrap();
        assert_eq!(head, "#cloud-config");
        let v: Value = serde_json::from_str(body).unwrap();
        assert_eq!(v["users"][0]["name"], "kiti");
        assert_eq!(
            v["users"][0]["ssh_authorized_keys"][0],
            "ssh-ed25519 AAAAkey \"quoted\" me"
        );
        assert_eq!(v["ssh_pwauth"], false);
        assert_eq!(v["ssh_deletekeys"], true);
        // cloud-init writes `ssh_keys` instead of generating any keys.
        assert!(v.get("ssh_genkeytypes").is_none());
        assert_eq!(v["ssh_keys"]["ed25519_public"], "ssh-ed25519 AAAAC3 bm-1");
        assert!(
            v["ssh_keys"]["ed25519_private"]
                .as_str()
                .unwrap()
                .contains("BEGIN OPENSSH")
        );
    }

    #[test]
    fn static_network() {
        let n = node();
        let d = network_data(
            &n,
            "52:54:00:30:3D:01",
            &net(),
            &["1.1.1.1".parse().unwrap()],
        );
        assert_eq!(d["links"][0]["ethernet_mac_address"], "52:54:00:30:3d:01");
        let nw = &d["networks"][0];
        assert_eq!(nw["type"], "ipv4");
        assert_eq!(nw["ip_address"], "172.30.61.11");
        assert_eq!(nw["netmask"], "255.255.255.0");
        assert_eq!(nw["routes"][0]["gateway"], "172.30.61.1");
        assert_eq!(d["services"][0]["address"], "1.1.1.1");

        let mut no_gw = net();
        no_gw.gateway = None;
        no_gw.prefix_length = Some(16);
        let d = network_data(&n, "52:54:00:30:3d:01", &no_gw, &[]);
        assert_eq!(d["networks"][0]["netmask"], "255.255.0.0");
        assert_eq!(d["networks"][0]["routes"], json!([]));
    }

    #[test]
    fn v6_netmask() {
        assert_eq!(
            mask("fd00::5".parse().unwrap(), 64),
            "ffff:ffff:ffff:ffff::"
        );
        assert_eq!(mask("10.0.0.1".parse().unwrap(), 0), "0.0.0.0");
    }

    #[test]
    fn documents() {
        let cfg = DriverConfig {
            driver: "redfish",
            boot_interface: "ipxe",
            driver_info: json!({ "redfish_address": "http://x" }),
        };
        let doc = ironic_node(&node(), &cfg, "x86_64");
        assert_eq!(doc["deploy_interface"], "direct");
        assert_eq!(doc["properties"]["cpu_arch"], "x86_64");
        let p = instance_info("https://h:6385/images/os.raw", "ab");
        assert_eq!(p[0]["value"]["image_os_hash_value"], "ab");
        let cd = config_drive("u-1", &node(), "#cloud-config\n{}", &json!({}));
        assert_eq!(cd["meta_data"]["hostname"], "bm-1");
    }
}

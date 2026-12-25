// SPDX-License-Identifier: Apache-2.0
//! What a provisioned node is told at first boot (pure): the config drive
//! (cloud-init user data, network data, metadata) and the Ironic node.

use std::collections::BTreeMap;
use std::net::IpAddr;

use kiti_api::v1alpha1::{BootMode, Node, ProvisioningNetwork, Pxe};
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
    render(&base_user_data(hostname, user, authorized_key, host_key))
}

fn render(doc: &Value) -> String {
    format!("#cloud-config\n{doc:#}\n")
}

/// cloud-config keys kiti owns: the login user, SSH keys, host name and
/// time servers. `spec.os.userData` may not set them.
pub const RESERVED_USER_DATA: &[&str] = &[
    "hostname",
    "fqdn",
    "preserve_hostname",
    "prefer_fqdn_over_hostname",
    "users",
    "user",
    "groups",
    "disable_root",
    "ssh_pwauth",
    "ssh_deletekeys",
    "ssh_keys",
    "ssh_genkeytypes",
    "ssh_authorized_keys",
    "ssh",
    "chpasswd",
    "password",
    "ntp",
];

/// What the kit adds to kiti's cloud-config for a PXE node.
#[derive(Clone, Copy, Debug)]
pub struct Customisation<'a> {
    /// `spec.host.ntp`.
    pub ntp: &'a [String],
    /// `spec.os.packages`.
    pub packages: &'a [String],
    /// `spec.os.userData`.
    pub extra: &'a BTreeMap<String, Value>,
    /// Proxy URLs (without credentials) for the package manager, from the
    /// kit's `spec.host.proxy`: `(http, https)`. Unused with `apt`.
    pub proxy: Option<(Option<&'a str>, Option<&'a str>)>,
    /// The Day-0 package mirror (`spec.os.packageMirror`): the node's only
    /// package source.
    pub apt: Option<&'a crate::apt::AptSource>,
}

/// [`user_data`] with the kit's customisation: time servers, packages, a
/// package proxy and `extra` merged in (lists appended, objects merged one
/// level deep, other values set). Reserved keys in `extra` are skipped
/// (validation rejects them).
pub fn custom_user_data(
    hostname: &str,
    user: &str,
    authorized_key: &str,
    host_key: &HostKey,
    c: &Customisation<'_>,
) -> String {
    let mut doc = base_user_data(hostname, user, authorized_key, host_key);
    if !c.ntp.is_empty() {
        doc["ntp"] = json!({"enabled": true, "servers": c.ntp});
    }
    if !c.packages.is_empty() {
        doc["packages"] = json!(c.packages);
    }
    if let Some(src) = c.apt {
        let (apt, ca_file) = crate::apt::apt_user_data(src);
        doc["apt"] = apt;
        doc["write_files"] = json!([ca_file]);
    } else if let Some((http, https)) = c.proxy {
        let mut apt = serde_json::Map::new();
        if let Some(h) = http {
            apt.insert("http_proxy".into(), json!(h));
        }
        if let Some(h) = https {
            apt.insert("https_proxy".into(), json!(h));
        }
        if !apt.is_empty() {
            doc["apt"] = Value::Object(apt);
        }
    }
    let obj = doc.as_object_mut().expect("object");
    for (k, v) in c.extra {
        if RESERVED_USER_DATA.contains(&k.as_str()) {
            tracing::warn!(key = %k, "spec.os.userData: key reserved by kiti, ignored");
            continue;
        }
        match (obj.get_mut(k), v) {
            (Some(Value::Array(mine)), Value::Array(theirs)) => mine.extend(theirs.iter().cloned()),
            (Some(Value::Object(mine)), Value::Object(theirs)) => {
                for (k2, v2) in theirs {
                    mine.insert(k2.clone(), v2.clone());
                }
            }
            _ => {
                obj.insert(k.clone(), v.clone());
            }
        }
    }
    render(&doc)
}

fn base_user_data(hostname: &str, user: &str, authorized_key: &str, host_key: &HostKey) -> Value {
    json!({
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
    })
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
    let mut doc = json!({
        "name": node.name,
        "driver": cfg.driver,
        "boot_interface": cfg.boot_interface,
        "deploy_interface": "direct",
        "driver_info": cfg.driver_info,
        "properties": { "cpu_arch": cpu_arch },
        "extra": { "kiti": true },
    });
    for (k, v) in cfg.interfaces {
        doc[*k] = json!(v);
    }
    doc
}

/// Ironic's boot mode capability value.
fn boot_mode(m: BootMode) -> &'static str {
    match m {
        BootMode::Uefi | BootMode::UefiSecureBoot => "uefi",
        BootMode::Legacy => "bios",
    }
}

/// JSON patch setting the image to deploy, the boot mode (secure boot
/// included) and the root device hint.
pub fn instance_info(image_url: &str, sha256: &str, pxe: &Pxe) -> Value {
    let secure = pxe.boot_mode == BootMode::UefiSecureBoot;
    let mut caps = json!({ "boot_mode": boot_mode(pxe.boot_mode) });
    if secure {
        caps["secure_boot"] = json!("true");
    }
    let mut patch = vec![
        json!({ "op": "add", "path": "/instance_info", "value": {
            "image_source": image_url,
            "image_os_hash_algo": "sha256",
            "image_os_hash_value": sha256,
            "image_disk_format": "raw",
            "capabilities": caps,
        }}),
        json!({ "op": "add", "path": "/properties/capabilities",
            "value": format!("boot_mode:{}{}", boot_mode(pxe.boot_mode), if secure { ",secure_boot:true" } else { "" }) }),
    ];
    patch.push(match &pxe.root_device {
        Some(dev) => {
            json!({ "op": "add", "path": "/properties/root_device", "value": { "name": dev } })
        }
        None => json!({ "op": "add", "path": "/properties/root_device", "value": {} }),
    });
    Value::Array(patch)
}

/// Whether `/proc/cmdline` already carries every argument.
pub fn has_kernel_args(cmdline: &str, args: &[String]) -> bool {
    let present: Vec<&str> = cmdline.split_whitespace().collect();
    args.iter().all(|a| present.contains(&a.as_str()))
}

/// A GRUB drop-in (`/etc/default/grub.d/*.cfg`, sourced by `update-grub`)
/// appending `args` to the kernel command line. Arguments are validated
/// to need no quoting.
pub fn grub_dropin(args: &[String]) -> String {
    format!(
        "# Managed by kiti (spec.os.kernelArgs)\nGRUB_CMDLINE_LINUX=\"$GRUB_CMDLINE_LINUX {}\"\n",
        args.join(" ")
    )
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

    fn pxe(extra: &Value) -> Pxe {
        let mut v = json!({
            "image": {"url": "https://e/os.raw", "checksum": "sha256:00"},
            "network": {"interface": "br", "address": "172.30.61.1",
                "rangeStart": "172.30.61.100", "rangeEnd": "172.30.61.199"},
        });
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn customised_user_data_merges_and_protects() {
        let hk = HostKey {
            private_openssh: "PRIV".into(),
            public_openssh: "ssh-ed25519 AAAA bm-1".into(),
        };
        let extra: BTreeMap<String, Value> = serde_json::from_value(json!({
            "runcmd": [["touch", "/x"]],
            "packages": ["jq"],
            "apt": {"primary": [{"arches": ["default"], "uri": "http://mirror"}]},
            "users": [{"name": "evil"}],
            "ssh_authorized_keys": ["ssh-ed25519 BAD"],
            "timezone": "UTC",
        }))
        .unwrap();
        let ntp = ["10.0.0.1".to_owned()];
        let packages = ["chrony".to_owned()];
        let c = Customisation {
            ntp: &ntp,
            packages: &packages,
            extra: &extra,
            proxy: Some((Some("http://proxy:3128"), None)),
            apt: None,
        };
        let ud = custom_user_data("bm-1", "kiti", "ssh-ed25519 KEY", &hk, &c);
        let v: Value = serde_json::from_str(ud.split_once('\n').unwrap().1).unwrap();
        assert_eq!(v["ntp"], json!({"enabled": true, "servers": ["10.0.0.1"]}));
        assert_eq!(v["packages"], json!(["chrony", "jq"]));
        assert_eq!(v["runcmd"], json!([["touch", "/x"]]));
        assert_eq!(v["timezone"], "UTC");
        assert_eq!(v["apt"]["http_proxy"], "http://proxy:3128");
        assert_eq!(v["apt"]["primary"][0]["uri"], "http://mirror");
        assert_eq!(v["users"][0]["name"], "kiti");
        assert_eq!(v["users"].as_array().unwrap().len(), 1);
        assert!(v.get("ssh_authorized_keys").is_none());

        let empty = BTreeMap::new();
        let plain = Customisation {
            ntp: &[],
            packages: &[],
            extra: &empty,
            proxy: None,
            apt: None,
        };
        assert_eq!(
            custom_user_data("bm-1", "kiti", "k", &hk, &plain),
            user_data("bm-1", "kiti", "k", &hk)
        );
    }

    #[test]
    fn package_mirror_replaces_sources_and_proxy() {
        let hk = HostKey {
            private_openssh: "PRIV".into(),
            public_openssh: "ssh-ed25519 AAAA bm-1".into(),
        };
        let extra: BTreeMap<String, Value> =
            serde_json::from_value(json!({"write_files": [{"path": "/etc/motd", "content": "x"}]}))
                .unwrap();
        let src = crate::apt::AptSource {
            url: "https://172.30.61.1:6385/images/apt-20261213T000000Z/".into(),
            host: "172.30.61.1".into(),
            ca_pem: "PEM".into(),
        };
        let c = Customisation {
            ntp: &[],
            packages: &["jq".to_owned()],
            extra: &extra,
            proxy: Some((Some("http://proxy:3128"), None)),
            apt: Some(&src),
        };
        let ud = custom_user_data("bm-1", "kiti", "k", &hk, &c);
        let v: Value = serde_json::from_str(ud.split_once('\n').unwrap().1).unwrap();
        assert_eq!(v["packages"], json!(["jq"]));
        assert!(v["apt"].get("http_proxy").is_none());
        assert_eq!(v["apt"]["preserve_sources_list"], false);
        assert_eq!(v["write_files"][0]["path"], crate::apt::NODE_CA);
        assert_eq!(v["write_files"][1]["path"], "/etc/motd");
    }

    #[test]
    fn kernel_args() {
        let args = vec!["isolcpus=2-3".to_owned(), "nohz_full=2-3".to_owned()];
        assert!(has_kernel_args(
            "BOOT_IMAGE=/vmlinuz isolcpus=2-3 nohz_full=2-3 ro",
            &args
        ));
        assert!(!has_kernel_args("BOOT_IMAGE=/vmlinuz isolcpus=2-3", &args));
        assert_eq!(
            grub_dropin(&args),
            "# Managed by kiti (spec.os.kernelArgs)\nGRUB_CMDLINE_LINUX=\"$GRUB_CMDLINE_LINUX isolcpus=2-3 nohz_full=2-3\"\n"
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
            interfaces: &[],
            driver_info: json!({ "redfish_address": "http://x" }),
        };
        let doc = ironic_node(&node(), &cfg, "x86_64");
        assert_eq!(doc["deploy_interface"], "direct");
        assert_eq!(doc["properties"]["cpu_arch"], "x86_64");
        let p = instance_info("https://h:6385/images/os.raw", "ab", &pxe(&json!({})));
        assert_eq!(p[0]["value"]["image_os_hash_value"], "ab");
        assert_eq!(p[0]["value"]["capabilities"], json!({"boot_mode": "uefi"}));
        assert_eq!(p[1]["value"], "boot_mode:uefi");
        assert_eq!(p[2]["value"], json!({}));
        let p = instance_info(
            "u",
            "ab",
            &pxe(&json!({"bootMode": "uefi-secure-boot", "rootDevice": "/dev/sda"})),
        );
        assert_eq!(p[0]["value"]["capabilities"]["secure_boot"], "true");
        assert_eq!(p[1]["value"], "boot_mode:uefi,secure_boot:true");
        assert_eq!(p[2]["value"], json!({"name": "/dev/sda"}));
        let p = instance_info("u", "ab", &pxe(&json!({"bootMode": "legacy"})));
        assert_eq!(p[1]["value"], "boot_mode:bios");
        let idrac = DriverConfig {
            driver: "idrac",
            boot_interface: "ipxe",
            interfaces: &[("power_interface", "idrac-redfish")],
            driver_info: json!({}),
        };
        assert_eq!(
            ironic_node(&node(), &idrac, "x86_64")["power_interface"],
            "idrac-redfish"
        );
        let cd = config_drive("u-1", &node(), "#cloud-config\n{}", &json!({}));
        assert_eq!(cd["meta_data"]["hostname"], "bm-1");
    }
}

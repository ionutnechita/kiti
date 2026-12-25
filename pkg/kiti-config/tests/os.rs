// SPDX-License-Identifier: Apache-2.0
//! Validation rules of the `pxe` OS provider.

use kiti_config::{Loader, validate};

fn codes(network: &str, nodes: &str) -> Vec<&'static str> {
    codes_with(network, nodes, "")
}

/// `extra`: more `spec.os` lines (each `    key: value\n`).
fn codes_with(network: &str, nodes: &str, extra: &str) -> Vec<&'static str> {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("k.yaml");
    std::fs::write(
        &p,
        format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: r}}\nspec:\n  \
             cluster: {{provider: rke2}}\n  os:\n    provider: pxe\n    \
             image: {{url: 'https://example.com/u.img', checksum: 'sha256:{}'}}\n    \
             network: {network}\n{extra}  nodes:\n{nodes}",
            "ab".repeat(32)
        ),
    )
    .unwrap();
    let kit = Loader::new().load(&p).unwrap().kit;
    validate(&kit).into_iter().map(|f| f.code).collect()
}

const NET: &str = "{interface: br, address: 172.30.61.1, rangeStart: 172.30.61.100, rangeEnd: 172.30.61.199, gateway: 172.30.61.1}";
const BMC: &str = "bmc: {address: 'redfish+http://172.30.61.2:8000/redfish/v1/Systems/bm-1', username: admin, password: {env: P}}";
const SSH: &str = "ssh: {user: kiti, key: {file: id}}";

fn node(addr: &str, extra: &str) -> String {
    format!(
        "    - {{name: bm-1, address: {addr}, mac: '52:54:00:30:3d:01', roles: [control-plane, etcd], {extra}}}\n"
    )
}

fn os_codes(c: &[&'static str]) -> Vec<&'static str> {
    c.iter().copied().filter(|c| c.starts_with("os.")).collect()
}

#[test]
fn lab_kit_is_valid() {
    let c = codes(NET, &node("172.30.61.11", &format!("{BMC}, {SSH}")));
    assert!(os_codes(&c).is_empty(), "{c:?}");
}

#[test]
fn nodes_need_ssh_key_and_a_static_address() {
    let c = codes(NET, &node("172.30.61.11", "ssh: {user: kiti}"));
    assert!(c.contains(&"os.ssh.key"), "{c:?}");
    let c = codes(NET, &node("172.30.61.11", BMC));
    assert!(c.contains(&"os.ssh"), "{c:?}");
    let c = codes(NET, &node("10.9.9.9", &format!("{BMC}, {SSH}")));
    assert!(c.contains(&"os.address"), "{c:?}");
    let c = codes(NET, &node("172.30.61.150", &format!("{BMC}, {SSH}")));
    assert!(c.contains(&"os.address.range"), "{c:?}");
}

#[test]
fn ssh_user_and_host_key() {
    let c = codes(
        NET,
        &node(
            "172.30.61.11",
            &format!("{BMC}, ssh: {{user: Bad, key: {{file: id}}, hostKey: 'ssh-ed25519 AAAA'}}"),
        ),
    );
    assert!(c.contains(&"os.ssh.user"), "{c:?}");
    assert!(c.contains(&"os.ssh.host-key"), "{c:?}");
}

#[test]
fn bmc_address_must_match_protocol() {
    let ipmi = "bmc: {address: 'redfish://10.0.0.1/redfish/v1/Systems/1', protocol: ipmi, username: a, password: {env: P}}";
    let c = codes(NET, &node("172.30.61.11", &format!("{ipmi}, {SSH}")));
    assert!(c.contains(&"os.bmc.address"), "{c:?}");
    let bogus = "bmc: {address: 'ftp://10.0.0.1/x', username: a, password: {env: P}}";
    let c = codes(NET, &node("172.30.61.11", &format!("{bogus}, {SSH}")));
    assert!(c.contains(&"os.bmc.address"), "{c:?}");
}

#[test]
fn irmc_is_refused_for_pxe() {
    let irmc = "bmc: {address: 'irmc://10.0.0.1', protocol: irmc, username: a, password: {env: P}}";
    let c = codes(NET, &node("172.30.61.11", &format!("{irmc}, {SSH}")));
    assert!(c.contains(&"os.bmc.protocol"), "{c:?}");
    assert!(!c.contains(&"os.bmc.address"), "{c:?}");
    let c = codes(NET, &node("172.30.61.11", &format!("{BMC}, {SSH}")));
    assert!(!c.contains(&"os.bmc.protocol"), "{c:?}");
}

#[test]
fn network_shape() {
    let bad = "{interface: br, address: 172.30.61.1, prefixLength: 40, rangeStart: 172.30.61.100, rangeEnd: 172.30.62.199}";
    let c = codes(bad, &node("172.30.61.11", &format!("{BMC}, {SSH}")));
    assert!(c.contains(&"os.network.prefix"), "{c:?}");
    let off =
        "{interface: br, address: 172.30.61.1, rangeStart: 172.30.61.100, rangeEnd: 172.30.62.199}";
    let c = codes(off, &node("172.30.61.11", &format!("{BMC}, {SSH}")));
    assert!(c.contains(&"os.network.range"), "{c:?}");
}

#[test]
fn nodes_without_bmc_are_powered_by_hand() {
    let c = codes(NET, &node("172.30.61.11", SSH));
    assert!(c.contains(&"os.bmc.manual"), "{c:?}");
    assert!(!c.contains(&"os.bmc"), "{c:?}");
    let c = codes(NET, &node("172.30.61.11", &format!("{BMC}, {SSH}")));
    assert!(!c.contains(&"os.bmc.manual"), "{c:?}");
}

#[test]
fn node_images_name_nodes_and_are_pinned() {
    let ok = format!(
        "    nodeImages:\n      bm-1: {{url: 'https://example.com/rt.img', checksum: 'sha256:{}'}}\n",
        "cd".repeat(32)
    );
    let nodes = node("172.30.61.11", &format!("{BMC}, {SSH}"));
    let c = codes_with(NET, &nodes, &ok);
    assert!(
        !c.contains(&"os.node-images") && !c.contains(&"image.checksum"),
        "{c:?}"
    );
    let bad =
        "    nodeImages:\n      bm-9: {url: 'https://example.com/rt.img', checksum: 'md5:00'}\n";
    let c = codes_with(NET, &nodes, bad);
    assert!(c.contains(&"os.node-images"), "{c:?}");
    assert!(c.contains(&"image.checksum"), "{c:?}");
}

#[test]
fn ironic_ports() {
    let nodes = node("172.30.61.11", &format!("{BMC}, {SSH}"));
    let custom = "{interface: br, address: 172.30.61.1, rangeStart: 172.30.61.100, rangeEnd: 172.30.61.199, ironicApiPort: 16385, ironicHttpPort: 16180}";
    assert!(!codes(custom, &nodes).contains(&"ironic.ports"));
    let same = "{interface: br, address: 172.30.61.1, rangeStart: 172.30.61.100, rangeEnd: 172.30.61.199, ironicApiPort: 8080, ironicHttpPort: 8080}";
    assert!(codes(same, &nodes).contains(&"ironic.ports"));
    let zero = "{interface: br, address: 172.30.61.1, rangeStart: 172.30.61.100, rangeEnd: 172.30.61.199, ironicHttpPort: 0}";
    assert!(codes(zero, &nodes).contains(&"ironic.ports"));
    // The registry's default port 9000.
    let registry = "{interface: br, address: 172.30.61.1, rangeStart: 172.30.61.100, rangeEnd: 172.30.61.199, ironicHttpPort: 9000}";
    assert!(codes(registry, &nodes).contains(&"ironic.ports"));
}

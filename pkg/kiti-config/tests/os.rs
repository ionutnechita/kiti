// SPDX-License-Identifier: Apache-2.0
//! Validation rules of the `pxe` OS provider.

use kiti_config::{Loader, validate};

fn codes(network: &str, nodes: &str) -> Vec<&'static str> {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("k.yaml");
    std::fs::write(
        &p,
        format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: r}}\nspec:\n  \
             cluster: {{provider: rke2}}\n  os:\n    provider: pxe\n    \
             image: {{url: 'https://example.com/u.img', checksum: 'sha256:{}'}}\n    \
             network: {network}\n  nodes:\n{nodes}",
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
fn nodes_need_bmc_ssh_key_and_a_static_address() {
    let c = codes(NET, &node("172.30.61.11", "ssh: {user: kiti}"));
    assert!(c.contains(&"os.bmc"), "{c:?}");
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

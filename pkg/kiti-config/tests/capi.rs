// SPDX-License-Identifier: Apache-2.0
//! Validation rules of the `capi` cluster provider (Metal3).

use kiti_config::{Loader, validate};

fn codes(cluster: &str, nodes: &str, extra: &str) -> Vec<&'static str> {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("k.yaml");
    std::fs::write(
        &p,
        format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: m}}\nspec:\n  \
             cluster: {cluster}\n{extra}  nodes:\n{nodes}"
        ),
    )
    .unwrap();
    let kit = Loader::new().load(&p).unwrap().kit;
    validate(&kit).into_iter().map(|f| f.code).collect()
}

fn cluster(extra: &str) -> String {
    format!(
        "{{provider: capi, controlPlaneEndpoint: 10.0.0.200{extra}, infrastructure: {{provider: metal3, \
         image: {{url: 'https://example.com/os.qcow2', checksum: 'sha256:{}'}}, \
         provisioning: {{interface: br0, address: 10.0.0.1, rangeStart: 10.0.0.100, rangeEnd: 10.0.0.150}}}}}}",
        "a".repeat(64)
    )
}

fn node(i: u8, roles: &str, mac: &str) -> String {
    format!(
        "    - {{name: n{i}, address: 10.0.0.{i}, roles: [{roles}], mac: '{mac}', \
         ssh: {{user: kiti, key: {{env: K}}}}, \
         bmc: {{address: 'redfish+http://10.0.0.1:8000/redfish/v1/Systems/{i}', username: admin, password: {{env: P}}}}}}\n"
    )
}

#[test]
fn valid_kit_has_no_capi_findings() {
    let nodes = node(1, "control-plane, etcd", "52:54:00:00:00:01")
        + &node(2, "worker", "52:54:00:00:00:02");
    let c = codes(&cluster(", version: v1.35.12+rke2r1"), &nodes, "");
    assert_eq!(c, ["host.ntp"]);
}

#[test]
fn version_roles_and_os() {
    let nodes = node(1, "control-plane", "52:54:00:00:00:01");
    let c = codes(
        &cluster(", version: v1.35.12"),
        &nodes,
        "  os: {provider: pxe, image: {url: 'https://x/i', checksum: 'sha256:00'}, network: {interface: e, address: 10.0.0.1, rangeStart: 10.0.0.100, rangeEnd: 10.0.0.150}}\n",
    );
    let two = nodes.clone() + &node(2, "control-plane, etcd", "52:54:00:00:00:02");
    assert!(codes(&cluster(""), &two, "").contains(&"capi.control-planes"));
    for code in ["capi.version", "capi.roles", "capi.os"] {
        assert!(c.contains(&code), "{code}: {c:?}");
    }
}

#[test]
fn hosts_need_bmc_mac_and_static_addresses() {
    let nodes = node(1, "control-plane, etcd", "52:54:00:00:00:01")
        + &node(2, "worker", "52:54:00:00:00:01")
        + "    - {name: n3, address: 10.0.0.120, roles: [worker]}\n";
    let c = codes(&cluster(""), &nodes, "");
    for code in [
        "metal3.duplicate-mac",
        "metal3.mac",
        "metal3.bmc",
        "metal3.address-range",
    ] {
        assert!(c.contains(&code), "{code}: {c:?}");
    }
}

#[test]
fn nodes_without_a_login_key_are_flagged() {
    let with_key = node(1, "control-plane, etcd", "52:54:00:00:00:01");
    let no_key = node(2, "worker", "52:54:00:00:00:02").replace(", key: {env: K}", "");
    let no_ssh =
        node(3, "worker", "52:54:00:00:00:03").replace("ssh: {user: kiti, key: {env: K}}, ", "");
    let c = codes(&cluster(""), &(with_key + &no_key + &no_ssh), "");
    assert_eq!(c.iter().filter(|c| **c == "capi.login").count(), 2, "{c:?}");
}

#[test]
fn endpoint_must_be_free_and_outside_dhcp() {
    let nodes = node(1, "control-plane, etcd", "52:54:00:00:00:01");
    let c = codes(&cluster("").replace("10.0.0.200", "10.0.0.1"), &nodes, "");
    assert!(c.contains(&"capi.endpoint"), "{c:?}");
    let c = codes(&cluster("").replace("10.0.0.200", "10.0.0.110"), &nodes, "");
    assert!(c.contains(&"metal3.address-range"), "{c:?}");
    let c = codes(
        &cluster("").replace("provider: metal3,", "provider: metal3, rootDevice: vda,"),
        &nodes,
        "",
    );
    assert!(c.contains(&"metal3.root-device"), "{c:?}");
    let c = codes(&cluster("").replace("10.0.0.200", "10.9.0.200"), &nodes, "");
    assert!(c.contains(&"metal3.network"), "{c:?}");
}

#[test]
fn nodes_must_be_in_the_provisioning_network() {
    let nodes =
        node(1, "control-plane, etcd", "52:54:00:00:00:01").replace("10.0.0.1,", "10.0.1.1,");
    let c = codes(&cluster(""), &nodes, "");
    assert!(c.contains(&"metal3.network"), "{c:?}");
}

#[test]
fn irmc_is_refused_for_metal3() {
    let nodes = node(1, "control-plane, etcd", "52:54:00:00:00:01").replace(
        "address: 'redfish+http://10.0.0.1:8000/redfish/v1/Systems/1'",
        "address: 'irmc://10.0.0.50', protocol: irmc",
    );
    let c = codes(&cluster(""), &nodes, "");
    assert!(c.contains(&"metal3.bmc.protocol"), "{c:?}");
}

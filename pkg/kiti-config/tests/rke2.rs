// SPDX-License-Identifier: Apache-2.0
//! Validation rules of the `rke2` cluster provider.

use kiti_config::{Loader, validate};

fn codes(cluster: &str, nodes: &str) -> Vec<&'static str> {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("k.yaml");
    std::fs::write(
        &p,
        format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: r}}\nspec:\n  \
             cluster: {cluster}\n  nodes:\n{nodes}"
        ),
    )
    .unwrap();
    let kit = Loader::new().load(&p).unwrap().kit;
    validate(&kit).into_iter().map(|f| f.code).collect()
}

const SSH: &str = "ssh: {user: kiti}";

fn node(i: u8, roles: &str) -> String {
    format!("    - {{name: n{i}, address: 10.0.0.{i}, roles: [{roles}], {SSH}}}\n")
}

#[test]
fn valid_kit_has_no_rke2_findings() {
    let nodes = node(1, "control-plane, etcd") + &node(2, "worker");
    let c = codes(
        "{provider: rke2, version: v1.35.12+rke2r1, config: {kubelet-arg: [a=b]}}",
        &nodes,
    );
    assert!(c.iter().all(|c| !c.starts_with("rke2.")), "{c:?}");
}

#[test]
fn version_must_be_an_rke2_release() {
    let nodes = node(1, "control-plane, etcd");
    assert!(codes("{provider: rke2, version: v1.35.12}", &nodes).contains(&"rke2.version"));
    assert!(codes("{provider: rke2, version: v1.35.12+rke2r}", &nodes).contains(&"rke2.version"));
    assert!(!codes("{provider: rke2, version: v1.35.12+rke2r2}", &nodes).contains(&"rke2.version"));
}

#[test]
fn split_server_roles_are_rejected() {
    let nodes = node(1, "control-plane, etcd") + &node(2, "etcd") + &node(3, "control-plane");
    let c = codes("{provider: rke2}", &nodes);
    assert_eq!(c.iter().filter(|c| **c == "rke2.roles").count(), 2, "{c:?}");
}

#[test]
fn kiti_managed_config_keys_are_reserved() {
    let nodes = node(1, "control-plane, etcd");
    let c = codes(
        "{provider: rke2, config: {token: x, cni: none, disable: [a]}}",
        &nodes,
    );
    assert_eq!(
        c.iter().filter(|c| **c == "rke2.config-reserved").count(),
        2,
        "{c:?}"
    );
}

// SPDX-License-Identifier: Apache-2.0
//! Validation of SSH jump hosts, BMC drivers and CAs, node labels, PXE
//! customisation and bring-your-own PKI.

use kiti_config::{Loader, validate};

fn codes(yaml: &str) -> Vec<&'static str> {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("k.yaml");
    std::fs::write(
        &p,
        format!("apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: r}}\n{yaml}"),
    )
    .unwrap();
    let kit = Loader::new().load(&p).unwrap().kit;
    validate(&kit).into_iter().map(|f| f.code).collect()
}

fn rke2(nodes: &str) -> Vec<&'static str> {
    codes(&format!(
        "spec:\n  host: {{ntp: [10.0.0.1]}}\n  cluster: {{provider: rke2}}\n  nodes:\n{nodes}"
    ))
}

const N1: &str = "    - {name: n1, address: 10.0.0.11, roles: [control-plane, etcd], ssh: {user: kiti, hostKey: 'ssh-ed25519 AAAA'}}\n";

#[test]
fn jump_hosts() {
    let ok = rke2(&format!(
        "{N1}    - {{name: n2, address: 192.168.9.12, roles: [worker], ssh: {{user: kiti, jump: {{node: n1}}}}}}\n"
    ));
    assert!(!ok.contains(&"ssh.jump"), "{ok:?}");
    let explicit = rke2(&format!(
        "{N1}    - {{name: n2, address: 192.168.9.12, roles: [worker], ssh: {{user: kiti, jump: {{address: bastion, user: ops}}}}}}\n"
    ));
    assert!(explicit.contains(&"ssh.jump.host-key"), "{explicit:?}");
    assert!(!explicit.contains(&"ssh.jump"), "{explicit:?}");
    for bad in [
        "jump: {node: nope}",
        "jump: {node: n2}",
        "jump: {node: n1, address: x}",
        "jump: {}",
        "jump: {node: n1, user: x}",
    ] {
        let c = rke2(&format!(
            "{N1}    - {{name: n2, address: 192.168.9.12, roles: [worker], ssh: {{user: kiti, {bad}}}}}\n"
        ));
        assert!(c.contains(&"ssh.jump"), "{bad}: {c:?}");
    }
    // Two hops.
    let c = rke2(&format!(
        "{N1}    - {{name: n2, address: 192.168.9.12, roles: [worker], ssh: {{user: kiti, jump: {{node: n1}}}}}}\n    - {{name: n3, address: 192.168.9.13, roles: [worker], ssh: {{user: kiti, jump: {{node: n2}}}}}}\n"
    ));
    assert!(c.contains(&"ssh.jump"), "{c:?}");
}

#[test]
fn labels_kiti_owns() {
    let c = rke2(
        "    - {name: n1, address: 10.0.0.11, roles: [control-plane, etcd], ssh: {user: k}, labels: {kiti.dev/role: x}}\n",
    );
    assert!(c.contains(&"node.labels"), "{c:?}");
}

fn pxe(extra: &str, bmc: &str) -> Vec<&'static str> {
    codes(&format!(
        "spec:\n  cluster: {{provider: rke2}}\n  os:\n    provider: pxe\n    \
         image: {{url: 'https://example.com/u.img', checksum: 'sha256:{}'}}\n    \
         network: {{interface: br, address: 172.30.61.1, rangeStart: 172.30.61.100, rangeEnd: 172.30.61.199}}\n{extra}  nodes:\n    \
         - {{name: bm-1, address: 172.30.61.11, mac: '52:54:00:30:3d:01', roles: [control-plane, etcd], \
         ssh: {{user: kiti, key: {{file: id}}}}, bmc: {bmc}}}\n",
        "ab".repeat(32)
    ))
}

#[test]
fn pxe_customisation() {
    let redfish =
        "{address: 'redfish://10.0.0.2/redfish/v1/Systems/1', username: a, password: {env: P}}";
    let ok = pxe(
        "    rootDevice: /dev/sda\n    bootMode: legacy\n    packages: [chrony]\n    kernelArgs: [isolcpus=2-3, 'hugepagesz=1G']\n    userData: {runcmd: [[touch, /x]]}\n",
        redfish,
    );
    assert!(!ok.iter().any(|c| c.starts_with("os.")), "{ok:?}");
    let bad = pxe(
        "    rootDevice: sda\n    packages: ['a b']\n    kernelArgs: ['a b', 'x=\"y\"']\n    userData: {users: [], ssh_authorized_keys: []}\n",
        redfish,
    );
    for code in [
        "os.root-device",
        "os.packages",
        "os.kernel-args",
        "os.user-data",
    ] {
        assert!(bad.contains(&code), "{code}: {bad:?}");
    }
}

#[test]
fn pxe_package_mirror() {
    let redfish =
        "{address: 'redfish://10.0.0.2/redfish/v1/Systems/1', username: a, password: {env: P}}";
    let ok = pxe(
        "    packages: [jq, 'tree=2.1.1-2ubuntu3.24.04.2']\n    packageMirror: {snapshot: 20261213T000000Z}\n",
        redfish,
    );
    assert!(!ok.iter().any(|c| c.starts_with("os.")), "{ok:?}");
    let defaults = pxe("    packages: [jq]\n    packageMirror: {}\n", redfish);
    assert!(
        !defaults.iter().any(|c| c.starts_with("os.")),
        "{defaults:?}"
    );
    let bad = pxe(
        "    packages: [-o, Jq]\n    packageMirror: {snapshot: '2026-12-13'}\n    userData: {apt: {conf: x}}\n",
        redfish,
    );
    for code in [
        "os.package-mirror.snapshot",
        "os.package-mirror.package",
        "os.package-mirror.user-data",
    ] {
        assert!(bad.contains(&code), "{code}: {bad:?}");
    }
    assert!(pxe("    packageMirror: {}\n", redfish).contains(&"os.package-mirror.unused"));
}

#[test]
fn bmc_protocols_and_ca() {
    for (bmc, valid) in [
        (
            "{address: 'idrac-redfish://10.0.0.2/redfish/v1/Systems/System.Embedded.1', protocol: idrac-redfish, username: a, password: {env: P}}",
            true,
        ),
        (
            "{address: 'idrac-virtualmedia+https://10.0.0.2/redfish/v1/Systems/1', protocol: idrac-virtualmedia, username: a, password: {env: P}}",
            true,
        ),
        (
            "{address: 'ilo5-redfish://10.0.0.2/redfish/v1/Systems/1', protocol: ilo5-redfish, username: a, password: {env: P}}",
            true,
        ),
        (
            "{address: 'irmc://10.0.0.2', protocol: irmc, username: a, password: {env: P}}",
            true,
        ),
        (
            "{address: 'ilo5-redfish://10.0.0.2/redfish/v1/Systems/1', protocol: idrac-redfish, username: a, password: {env: P}}",
            false,
        ),
        (
            "{address: 'redfish://10.0.0.2/redfish/v1/Systems/1', protocol: irmc, username: a, password: {env: P}}",
            false,
        ),
    ] {
        let c = pxe("", bmc);
        assert_eq!(!c.contains(&"os.bmc.address"), valid, "{bmc}: {c:?}");
    }
    let c = pxe(
        "",
        "{address: 'redfish://10.0.0.2/redfish/v1/Systems/1', username: a, password: {env: P}, caFile: bmc.pem, insecure: true}",
    );
    assert!(c.contains(&"bmc.ca"), "{c:?}");
}

#[test]
fn own_pki() {
    let c = codes(
        "spec:\n  host: {pki: {registry: {cert: r.pem, key: {file: r.key}}}}\n  cluster: {provider: kind}\n",
    );
    assert!(c.contains(&"pki.registry"), "{c:?}");
    let c = codes(
        "spec:\n  host: {pki: {ca: {cert: ca.pem, key: {file: ca.key}}, registry: {cert: r.pem, key: {file: r.key}}}}\n  cluster: {provider: kind}\n",
    );
    assert!(!c.contains(&"pki.registry"), "{c:?}");
}

#[test]
fn own_issuer() {
    let issuer = "issuer: {cert: i.pem, key: {file: i.key}}";
    let ca = "ca: {cert: ca.pem, key: {file: ca.key}}";
    let cm = "  services: {selected: [{name: cert-manager}]}\n";
    let c = codes(&format!(
        "spec:\n  host: {{pki: {{{issuer}}}}}\n  cluster: {{provider: kind}}\n{cm}"
    ));
    assert_eq!(c, ["pki.issuer"], "needs the CA");
    let c = codes(&format!(
        "spec:\n  host: {{pki: {{{ca}, {issuer}}}}}\n  cluster: {{provider: kind}}\n"
    ));
    assert_eq!(c, ["pki.issuer"], "unused without cert-manager");
    let c = codes(&format!(
        "spec:\n  host: {{pki: {{{ca}, {issuer}}}}}\n  cluster: {{provider: kind}}\n{cm}"
    ));
    assert!(c.is_empty(), "{c:?}");
}

fn load(yaml: &str) -> Result<kiti_api::v1alpha1::Kit, String> {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("k.yaml");
    std::fs::write(
        &p,
        format!("apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: r}}\n{yaml}"),
    )
    .unwrap();
    Loader::new()
        .load(&p)
        .map(|l| l.kit)
        .map_err(|e| format!("{e:?}"))
}

#[test]
fn node_ssh_defaults() {
    let kit = load(
        "spec:
  host: {ntp: [10.0.0.1]}
  cluster: {provider: rke2}
  nodeDefaults:
    ssh: {user: kiti, port: 2222, key: {file: id}, jump: {node: n1}}
  nodes:
    - {name: n1, address: 10.0.0.11, roles: [control-plane, etcd], ssh: {hostKey: 'ssh-ed25519 AAAA'}}
    - {name: n2, address: 192.168.9.12, roles: [worker], ssh: {user: ops, password: {env: PW}}}
    - {name: n3, address: 192.168.9.13, roles: [worker]}
",
    )
    .unwrap();
    let ssh = |i: usize| kit.spec.nodes[i].ssh.clone().unwrap();
    assert_eq!((ssh(0).user.as_str(), ssh(0).port), ("kiti", 2222));
    assert!(ssh(0).jump.is_none() && ssh(0).key.is_some());
    assert_eq!(ssh(1).user, "ops");
    assert!(ssh(1).key.is_none() && ssh(1).password.is_some());
    assert_eq!(ssh(2).jump.unwrap().node.as_deref(), Some("n1"));
    // Merged values are validated like a node's own.
    assert!(!validate(&kit).iter().any(|f| f.code == "ssh.jump"));

    // Without a default user a node's partial `ssh` is incomplete.
    let err = load(
        "spec:
  cluster: {provider: rke2}
  nodeDefaults: {ssh: {port: 2222}}
  nodes: [{name: n1, address: 10.0.0.11, roles: [control-plane], ssh: {key: {file: id}}}]
",
    )
    .unwrap_err();
    assert!(err.contains("user"), "{err}");
    let c = codes(
        "spec:
  cluster: {provider: rke2}
  nodeDefaults: {ssh: {user: k, port: 0}}
  nodes: [{name: n1, address: 10.0.0.11, roles: [control-plane, etcd]}]
",
    );
    assert!(c.contains(&"port"), "{c:?}");
}

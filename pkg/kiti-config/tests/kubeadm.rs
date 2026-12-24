// SPDX-License-Identifier: Apache-2.0
//! Validation of `provider: kubeadm` kits.

use kiti_api::v1alpha1::{Cluster, Kit, KubeadmCni};
use kiti_config::{Severity, validate};

fn kit(cluster: &str, roles: &str) -> Kit {
    let yaml = format!(
        "apiVersion: kiti.dev/v1alpha1
kind: Kit
metadata: {{name: k}}
spec:
  nodes:
    - name: n1
      address: 10.0.0.11
      roles: {roles}
      ssh: {{user: kiti}}
  cluster:
    provider: kubeadm
{cluster}"
    );
    serde_norway::from_str(&yaml).unwrap()
}

fn errors(k: &Kit) -> Vec<&'static str> {
    validate(k)
        .into_iter()
        .filter(|f| f.severity == Severity::Error)
        .map(|f| f.code)
        .collect()
}

#[test]
fn defaults_and_test_bed_fields() {
    let k = kit(
        "    kubelet: {failSwapOn: false}
    kubeProxy: {conntrack: {maxPerCore: 0}}
    ignorePreflightErrors: [Swap, SystemVerification]
    token: {env: KITI_KUBEADM_TOKEN}",
        "[control-plane, etcd]",
    );
    assert_eq!(errors(&k), Vec::<&str>::new());
    let Cluster::Kubeadm(c) = &k.spec.cluster else {
        panic!()
    };
    assert_eq!(c.cni, KubeadmCni::Flannel);
    assert_eq!(c.kubelet["failSwapOn"].as_bool(), Some(false));
}

#[test]
fn rejects_bad_settings() {
    let k = kit(
        "    cni: none
    kubelet: {cgroupDriver: cgroupfs}
    kubeProxy: {kind: X}
    ignorePreflightErrors: ['Swap,all']
    token: {value: not-a-token}",
        "[control-plane]",
    );
    let e = errors(&k);
    for code in ["kubeadm.reserved", "kubeadm.preflight", "kubeadm.token"] {
        assert!(e.contains(&code), "{code} missing in {e:?}");
    }
    assert_eq!(e.iter().filter(|c| **c == "kubeadm.reserved").count(), 2);
}

#[test]
fn etcd_needs_control_plane() {
    let k = kit("    version: v1.34.13", "[control-plane]");
    assert!(errors(&k).is_empty());
    let yaml = "apiVersion: kiti.dev/v1alpha1
kind: Kit
metadata: {name: k}
spec:
  nodes:
    - {name: n1, address: 10.0.0.11, roles: [control-plane], ssh: {user: kiti}}
    - {name: n2, address: 10.0.0.12, roles: [etcd, worker], ssh: {user: kiti}}
  cluster: {provider: kubeadm}
";
    let k: Kit = serde_norway::from_str(yaml).unwrap();
    assert_eq!(errors(&k), ["kubeadm.etcd"]);
}

#[test]
fn unknown_fields_are_rejected() {
    let yaml = "apiVersion: kiti.dev/v1alpha1
kind: Kit
metadata: {name: k}
spec:
  cluster: {provider: kubeadm, cnii: flannel}
";
    assert!(serde_norway::from_str::<Kit>(yaml).is_err());
}

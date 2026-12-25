// SPDX-License-Identifier: Apache-2.0
//! Validation of the KIND pass-through settings.

use kiti_config::{Loader, validate};

/// Finding codes for a KIND cluster whose `spec.cluster` mapping holds
/// `cluster` (JSON flow syntax, which YAML reads too).
fn codes(cluster: &str) -> Vec<(&'static str, String)> {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("k.yaml");
    std::fs::write(
        &p,
        format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: r}}\nspec:\n  \
             cluster: {{provider: kind, {cluster}}}\n"
        ),
    )
    .unwrap();
    let kit = Loader::new().load(&p).unwrap().kit;
    validate(&kit)
        .into_iter()
        .filter(|f| f.code.starts_with("kind."))
        .map(|f| (f.code, f.path))
        .collect()
}

#[test]
fn additive_settings_pass() {
    let c = codes(
        r#"featureGates: {InPlacePodVerticalScaling: true}, runtimeConfig: {"api/alpha": "true"},
        nodeLabels: {zone: a},
        extraMounts: [{hostPath: /srv/data, containerPath: /mnt/data, readOnly: true}],
        kubeadmConfigPatches: ["kind: ClusterConfiguration\napiServer: {extraArgs: {v: '2'}}\n"],
        containerdConfigPatches: ["[plugins.\"io.containerd.cri.v1.runtime\"]\n  enable_cdi = true\n"]"#,
    );
    assert!(c.is_empty(), "{c:?}");
}

#[test]
fn kitis_settings_cannot_be_replaced() {
    let c = codes(
        r#"nodeLabels: {ingress-ready: "false"},
        extraMounts: [{hostPath: data, containerPath: /etc/containerd},
                      {hostPath: /srv/../etc, containerPath: /etc/containerd/certs.d/x}],
        kubeadmConfigPatches: ["kind: KubeletConfiguration\nmaxPods: 10\n",
                               "kind: ClusterConfiguration\nnetworking: {podSubnet: 10.0.0.0/8}\n",
                               "just text"],
        containerdConfigPatches: ["[plugins.\"io.containerd.cri.v1.images\".registry]\n  config_path = \"/x\"\n"]"#,
    );
    let want = [
        ("kind.label", "spec.cluster.nodeLabels.ingress-ready"),
        ("kind.mount", "spec.cluster.extraMounts[0].hostPath"),
        ("kind.mount", "spec.cluster.extraMounts[0].containerPath"),
        ("kind.mount", "spec.cluster.extraMounts[1].hostPath"),
        ("kind.mount", "spec.cluster.extraMounts[1].containerPath"),
        ("kind.patch", "spec.cluster.kubeadmConfigPatches[0]"),
        ("kind.patch", "spec.cluster.kubeadmConfigPatches[1]"),
        ("kind.patch", "spec.cluster.kubeadmConfigPatches[2]"),
        ("kind.patch", "spec.cluster.containerdConfigPatches[0]"),
    ];
    for (code, path) in want {
        assert!(
            c.iter().any(|(c, p)| *c == code && p == path),
            "{code} {path} missing in {c:?}"
        );
    }
    assert_eq!(c.len(), want.len(), "{c:?}");
}

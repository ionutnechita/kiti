// SPDX-License-Identifier: Apache-2.0
//! Validation rules of `spec.extensions`.

use kiti_config::{Loader, validate};

fn codes(extensions: &str) -> Vec<&'static str> {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("k.yaml");
    std::fs::write(
        &p,
        format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: e}}\nspec:\n  \
             cluster: {{provider: kind}}\n  extensions: {extensions}\n"
        ),
    )
    .unwrap();
    let kit = Loader::new().load(&p).unwrap().kit;
    validate(&kit).into_iter().map(|f| f.code).collect()
}

const POLICY: &str = "{name: p1, resourceName: intel_vf, numVfs: 4, nicSelector: {vendor: '8086', pfNames: [ens1f0]}}";

#[test]
fn valid_extensions_have_no_findings() {
    let c = codes(&format!(
        "{{cpuManager: {{policy: static, reservedCpus: '0-1,4'}}, nodeFeatureDiscovery: {{}}, \
         gpu: {{intel: {{sharedDevNum: 2, enableMonitoring: true}}}}, \
         sriov: {{policies: [{POLICY}], networks: [{{name: net1, namespace: default, resourceName: intel_vf}}]}}}}"
    ));
    assert!(c.is_empty(), "{c:?}");
}

#[test]
fn cpu_manager_rules() {
    assert!(codes("{cpuManager: {policy: static}}").contains(&"cpu-manager.reserved"));
    assert!(!codes("{cpuManager: {policy: none}}").contains(&"cpu-manager.reserved"));
    for bad in ["'0-'", "'a'", "'3-1'", "'0,,1'", "''"] {
        let c = codes(&format!("{{cpuManager: {{reservedCpus: {bad}}}}}"));
        assert!(c.contains(&"cpu-manager.cpus"), "{bad}: {c:?}");
    }
    assert!(codes("{cpuManager: {reservedCpus: '0'}}").is_empty());
}

#[test]
fn gpu_rules() {
    assert!(codes("{gpu: {}}").contains(&"gpu.empty"));
    assert!(codes("{gpu: {intel: {sharedDevNum: 0}}}").contains(&"gpu.shared-dev-num"));
}

#[test]
fn sriov_rules() {
    assert!(codes("{sriov: {policies: []}}").contains(&"sriov.policies"));
    let bad_policy = "{name: P_1, resourceName: 'intel/vf', numVfs: 0, \
                      nicSelector: {vendor: '80861', deviceId: zz, pfNames: ['']}}";
    let c = codes(&format!("{{sriov: {{policies: [{bad_policy}]}}}}"));
    for code in [
        "sriov.name",
        "sriov.resource-name",
        "sriov.num-vfs",
        "sriov.selector",
    ] {
        assert!(c.contains(&code), "{code}: {c:?}");
    }
    assert_eq!(c.iter().filter(|c| **c == "sriov.selector").count(), 3);
    let empty_sel = "{name: p1, resourceName: r, numVfs: 1, nicSelector: {}}";
    assert!(codes(&format!("{{sriov: {{policies: [{empty_sel}]}}}}")).contains(&"sriov.selector"));

    let c = codes(&format!(
        "{{sriov: {{policies: [{POLICY}, {POLICY}], networks: [\
         {{name: net1, namespace: default, resourceName: other}}, \
         {{name: net1, namespace: Bad_NS, resourceName: intel_vf}}]}}}}"
    ));
    assert!(c.contains(&"sriov.resource"), "{c:?}");
    assert_eq!(
        c.iter().filter(|c| **c == "sriov.duplicate").count(),
        2,
        "{c:?}"
    );
    assert!(c.contains(&"sriov.name"), "{c:?}");
}

#[test]
fn unknown_fields_are_rejected() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("k.yaml");
    std::fs::write(
        &p,
        "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: e}\nspec:\n  \
         cluster: {provider: kind}\n  extensions: {gpu: {nvidia: {}}}\n",
    )
    .unwrap();
    assert!(Loader::new().load(&p).is_err());
}

#[test]
fn cpu_manager_reservations_and_options() {
    // A CPU quantity in kubeReserved also satisfies the static policy.
    assert!(codes("{cpuManager: {kubeReserved: {cpu: 500m, memory: 1Gi}}}").is_empty());
    assert!(
        codes("{cpuManager: {systemReserved: {memory: 1Gi}}}").contains(&"cpu-manager.reserved")
    );
    let c = codes("{cpuManager: {reservedCpus: '0', kubeReserved: {gpu: '1', memory: 'a=b'}}}");
    assert_eq!(
        c.iter()
            .filter(|c| **c == "cpu-manager.reserved-resource")
            .count(),
        2,
        "{c:?}"
    );
    assert!(
        codes("{cpuManager: {reservedCpus: '0', policyOptions: {full-pcpus-only: 'true'}, topologyManagerPolicy: single-numa-node}}")
            .is_empty()
    );
    let c = codes(
        "{cpuManager: {policy: none, policyOptions: {full-pcpus-only: 'yes', bogus: 'true'}}}",
    );
    assert_eq!(
        c.iter()
            .filter(|c| **c == "cpu-manager.policy-options")
            .count(),
        3,
        "{c:?}"
    );
    assert!(c.contains(&"cpu-manager.policy-option"), "{c:?}");
}

#[test]
fn sriov_network_options() {
    let net = |extra: &str| {
        codes(&format!(
            "{{sriov: {{policies: [{POLICY}], networks: [{{name: n, namespace: default, resourceName: intel_vf, {extra}}}]}}}}"
        ))
    };
    assert!(net("vlan: 100, vlanQos: 2, spoofChk: true, trust: false, linkState: auto, capabilities: [mac, ips]").is_empty());
    assert!(net("ipam: {type: host-local, subnet: 10.0.0.0/24, rangeStart: 10.0.0.10, rangeEnd: 10.0.0.20, routes: [{dst: 0.0.0.0/0, gw: 10.0.0.1}]}").is_empty());
    assert!(
        net("ipam: {type: whereabouts, range: 10.0.0.10-10.0.0.20/24, exclude: [10.0.0.16/30]}")
            .is_empty()
    );
    assert!(net("ipam: {type: raw, config: {type: static}}").is_empty());
    assert!(net("vlan: 5000").contains(&"sriov.vlan"));
    assert!(net("vlanQos: 2").contains(&"sriov.vlan"));
    let c = net(
        "ipam: {type: host-local, subnet: 10.0.0.0, rangeStart: 10.0.0.20, rangeEnd: 10.0.0.10, routes: [{dst: x}]}",
    );
    assert_eq!(c.iter().filter(|c| **c == "sriov.ipam").count(), 2, "{c:?}");
    assert!(c.contains(&"range.order"), "{c:?}");
    assert!(net("ipam: {type: whereabouts, range: nope}").contains(&"sriov.ipam"));
    assert!(net("ipam: {type: raw, config: {ranges: []}}").contains(&"sriov.ipam"));
}

#[test]
fn rt_kernel_and_gpu_options_parse() {
    assert!(
        codes("{nodeFeatureDiscovery: {rtKernel: false}, gpu: {intel: {enableMonitoring: true}}}")
            .is_empty()
    );
    // Removed upstream (operator 0.37): refused, not silently dropped.
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("k.yaml");
    std::fs::write(
        &p,
        "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: e}\nspec:\n  \
         cluster: {provider: kind}\n  extensions: {gpu: {intel: {resourceManager: true}}}\n",
    )
    .unwrap();
    assert!(Loader::new().load(&p).is_err());
}

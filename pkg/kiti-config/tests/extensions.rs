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

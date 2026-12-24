// SPDX-License-Identifier: Apache-2.0
//! Extensions (`spec.extensions`) as catalog services and Kubernetes objects.
//!
//! An extension that needs cluster software brings two things:
//! - [`services`]: catalog services to deploy with the kit's own (the
//!   operators and their dependencies);
//! - [`object_sets`]: the custom resources those operators act on, one apply
//!   set per extension, applied once every service it names in
//!   [`ObjectSet::after`] is ready and pruned when the extension goes away.
//!
//! Everything here is pure: rendering is tested without a cluster.

use std::collections::BTreeMap;

use kiti_api::v1alpha1::{Extensions, IntelGpu, Sriov, SriovDeviceType};
use serde_json::{Map, Value, json};

/// Catalog service names extensions select.
pub const NODE_FEATURE_DISCOVERY: &str = "node-feature-discovery";
pub const SRIOV_NETWORK_OPERATOR: &str = "sriov-network-operator";
pub const MULTUS: &str = "multus";
pub const CERT_MANAGER: &str = "cert-manager";
pub const INTEL_DEVICE_PLUGINS_OPERATOR: &str = "intel-device-plugins-operator";

/// The Intel GPU plugin, matching the operator's version. Mirrored through
/// the operator's catalog entry (`images`).
pub const INTEL_GPU_PLUGIN_IMAGE: &str = "docker.io/intel/intel-gpu-plugin:0.37.3@sha256:020e26fc01a9f22431af8e51b97506767a32f7e50599057546611d8399a0b28b";

/// Label Node Feature Discovery puts on nodes with SR-IOV capable NICs.
pub const SRIOV_CAPABLE_LABEL: &str = "feature.node.kubernetes.io/network-sriov.capable";
/// Label the rendered `NodeFeatureRule` puts on nodes with an Intel GPU.
pub const INTEL_GPU_LABEL: &str = "intel.feature.node.kubernetes.io/gpu";

/// Every object set an extension can render, so that sets of removed
/// extensions can be pruned.
pub const SET_NAMES: &[&str] = &["sriov", "gpu"];

/// Custom resources of one extension.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjectSet {
    /// One of [`SET_NAMES`].
    pub name: &'static str,
    /// Services that must be ready before the objects are applied.
    pub after: Vec<&'static str>,
    pub objects: Vec<Value>,
}

/// Catalog services the extensions need, in deploy order.
pub fn services(ext: &Extensions) -> Vec<&'static str> {
    let intel = ext.gpu.as_ref().is_some_and(|g| g.intel.is_some());
    let mut out = Vec::new();
    if ext.node_feature_discovery.is_some() || intel || ext.sriov.is_some() {
        out.push(NODE_FEATURE_DISCOVERY);
    }
    if intel {
        out.extend([CERT_MANAGER, INTEL_DEVICE_PLUGINS_OPERATOR]);
    }
    if ext.sriov.is_some() {
        // The operator's chart ships the NetworkAttachmentDefinition CRD.
        out.extend([SRIOV_NETWORK_OPERATOR, MULTUS]);
    }
    out
}

/// The extensions' custom resources. `namespace_of` maps a service name to
/// the namespace it is deployed in.
pub fn object_sets(ext: &Extensions, namespace_of: impl Fn(&str) -> String) -> Vec<ObjectSet> {
    let mut out = Vec::new();
    if let Some(s) = &ext.sriov {
        out.push(ObjectSet {
            name: "sriov",
            after: vec![SRIOV_NETWORK_OPERATOR, MULTUS],
            objects: sriov_objects(s, &namespace_of(SRIOV_NETWORK_OPERATOR)),
        });
    }
    if let Some(intel) = ext.gpu.as_ref().and_then(|g| g.intel.as_ref()) {
        out.push(ObjectSet {
            name: "gpu",
            after: vec![INTEL_DEVICE_PLUGINS_OPERATOR, NODE_FEATURE_DISCOVERY],
            objects: intel_gpu_objects(intel),
        });
    }
    out
}

/// The operator's `SriovOperatorConfig`, a `SriovNetworkNodePolicy` per
/// policy and a `SriovNetwork` per network, all in the operator's
/// `namespace` (networks are offered in their own namespace through
/// `networkNamespace`). The config daemon and the policies select the nodes
/// Node Feature Discovery labels SR-IOV capable.
pub fn sriov_objects(s: &Sriov, namespace: &str) -> Vec<Value> {
    // Part of the extension, not of the operator's service: the operator
    // must still run to clear its finalizer when the set is removed.
    let mut out = vec![json!({
        "apiVersion": "sriovnetwork.openshift.io/v1",
        "kind": "SriovOperatorConfig",
        "metadata": {"name": "default", "namespace": namespace},
        "spec": {
            "configDaemonNodeSelector": {SRIOV_CAPABLE_LABEL: "true"},
            "enableInjector": false,
            "enableOperatorWebhook": false,
            "logLevel": 2,
        },
    })];
    for p in &s.policies {
        let mut sel = Map::new();
        if let Some(v) = &p.nic_selector.vendor {
            sel.insert("vendor".into(), json!(v));
        }
        if let Some(d) = &p.nic_selector.device_id {
            sel.insert("deviceID".into(), json!(d));
        }
        if !p.nic_selector.pf_names.is_empty() {
            sel.insert("pfNames".into(), json!(p.nic_selector.pf_names));
        }
        out.push(json!({
            "apiVersion": "sriovnetwork.openshift.io/v1",
            "kind": "SriovNetworkNodePolicy",
            "metadata": {"name": p.name, "namespace": namespace},
            "spec": {
                "resourceName": p.resource_name,
                "numVfs": p.num_vfs,
                "nicSelector": sel,
                "deviceType": match p.device_type {
                    SriovDeviceType::Netdevice => "netdevice",
                    SriovDeviceType::VfioPci => "vfio-pci",
                },
                "nodeSelector": {SRIOV_CAPABLE_LABEL: "true"},
            },
        }));
    }
    for n in &s.networks {
        out.push(json!({
            "apiVersion": "sriovnetwork.openshift.io/v1",
            "kind": "SriovNetwork",
            "metadata": {"name": n.name, "namespace": namespace},
            "spec": {
                "resourceName": n.resource_name,
                "networkNamespace": n.namespace,
            },
        }));
    }
    out
}

/// A `NodeFeatureRule` labelling nodes with an Intel display-class GPU
/// driven by `i915` or `xe`, and the `GpuDevicePlugin` running on them (or
/// on `nodeSelector`). Both are cluster-scoped.
pub fn intel_gpu_objects(g: &IntelGpu) -> Vec<Value> {
    let gpu_with = |source: &str| {
        json!({"matchFeatures": [
            {"feature": "pci.device", "matchExpressions": {
                "vendor": {"op": "In", "value": ["8086"]},
                "class": {"op": "In", "value": ["0300", "0380"]},
            }},
            {"feature": source, "matchName": {"op": "In", "value": ["i915", "xe"]}},
        ]})
    };
    let node_selector = if g.node_selector.is_empty() {
        BTreeMap::from([(INTEL_GPU_LABEL.to_owned(), "true".to_owned())])
    } else {
        g.node_selector.clone()
    };
    vec![
        json!({
            "apiVersion": "nfd.k8s-sigs.io/v1alpha1",
            "kind": "NodeFeatureRule",
            "metadata": {"name": "kiti-intel-gpu"},
            "spec": {"rules": [{
                "name": "intel.gpu",
                "labels": {INTEL_GPU_LABEL: "true"},
                // `enabledmodule` covers OSes without `modules.builtin`.
                "matchAny": [gpu_with("kernel.loadedmodule"), gpu_with("kernel.enabledmodule")],
            }]},
        }),
        json!({
            "apiVersion": "deviceplugin.intel.com/v1",
            "kind": "GpuDevicePlugin",
            "metadata": {"name": "kiti-intel-gpu"},
            "spec": {
                "image": INTEL_GPU_PLUGIN_IMAGE,
                "sharedDevNum": g.shared_dev_num,
                "enableMonitoring": g.enable_monitoring,
                "nodeSelector": node_selector,
            },
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ext(yaml: &str) -> Extensions {
        serde_norway::from_str(yaml).unwrap()
    }

    const ALL: &str = "
cpuManager: {policy: static, reservedCpus: '0'}
nodeFeatureDiscovery: {}
gpu: {intel: {sharedDevNum: 4, enableMonitoring: true}}
sriov:
  policies:
    - {name: p1, resourceName: intel_vf, numVfs: 8, nicSelector: {vendor: '8086', deviceId: '1593', pfNames: [ens1f0]}, deviceType: vfio-pci}
    - {name: p2, resourceName: mlx_vf, numVfs: 2, nicSelector: {pfNames: [ens2f0]}}
  networks:
    - {name: net1, namespace: apps, resourceName: intel_vf}
";

    #[test]
    fn services_follow_the_extensions() {
        assert!(services(&Extensions::default()).is_empty());
        assert!(services(&ext("cpuManager: {reservedCpus: '0'}")).is_empty());
        assert!(services(&ext("gpu: {}")).is_empty());
        assert_eq!(
            services(&ext("nodeFeatureDiscovery: {}")),
            [NODE_FEATURE_DISCOVERY]
        );
        assert_eq!(
            services(&ext(ALL)),
            [
                NODE_FEATURE_DISCOVERY,
                CERT_MANAGER,
                INTEL_DEVICE_PLUGINS_OPERATOR,
                SRIOV_NETWORK_OPERATOR,
                MULTUS
            ]
        );
    }

    #[test]
    fn renders_sriov_policies_and_networks() {
        let sets = object_sets(&ext(ALL), |svc| format!("ns-{svc}"));
        assert_eq!(
            sets.iter().map(|s| s.name).collect::<Vec<_>>(),
            ["sriov", "gpu"]
        );
        let sriov = &sets[0];
        assert_eq!(sriov.after, [SRIOV_NETWORK_OPERATOR, MULTUS]);
        assert_eq!(
            sriov.objects[0],
            json!({
                "apiVersion": "sriovnetwork.openshift.io/v1",
                "kind": "SriovOperatorConfig",
                "metadata": {"name": "default", "namespace": "ns-sriov-network-operator"},
                "spec": {
                    "configDaemonNodeSelector": {SRIOV_CAPABLE_LABEL: "true"},
                    "enableInjector": false,
                    "enableOperatorWebhook": false,
                    "logLevel": 2,
                },
            })
        );
        assert_eq!(
            sriov.objects[1],
            json!({
                "apiVersion": "sriovnetwork.openshift.io/v1",
                "kind": "SriovNetworkNodePolicy",
                "metadata": {"name": "p1", "namespace": "ns-sriov-network-operator"},
                "spec": {
                    "resourceName": "intel_vf",
                    "numVfs": 8,
                    "nicSelector": {"vendor": "8086", "deviceID": "1593", "pfNames": ["ens1f0"]},
                    "deviceType": "vfio-pci",
                    "nodeSelector": {"feature.node.kubernetes.io/network-sriov.capable": "true"},
                },
            })
        );
        assert_eq!(
            sriov.objects[2]["spec"]["nicSelector"],
            json!({"pfNames": ["ens2f0"]})
        );
        assert_eq!(sriov.objects[2]["spec"]["deviceType"], "netdevice");
        assert_eq!(
            sriov.objects[3],
            json!({
                "apiVersion": "sriovnetwork.openshift.io/v1",
                "kind": "SriovNetwork",
                "metadata": {"name": "net1", "namespace": "ns-sriov-network-operator"},
                "spec": {"resourceName": "intel_vf", "networkNamespace": "apps"},
            })
        );
    }

    #[test]
    fn renders_intel_gpu_plugin() {
        let sets = object_sets(&ext(ALL), |svc| format!("ns-{svc}"));
        let gpu = &sets[1];
        assert_eq!(
            gpu.after,
            [INTEL_DEVICE_PLUGINS_OPERATOR, NODE_FEATURE_DISCOVERY]
        );
        let rule = &gpu.objects[0];
        assert_eq!(rule["kind"], "NodeFeatureRule");
        assert!(rule["metadata"].get("namespace").is_none());
        assert_eq!(rule["spec"]["rules"][0]["labels"][INTEL_GPU_LABEL], "true");
        assert_eq!(
            rule["spec"]["rules"][0]["matchAny"][1]["matchFeatures"][1]["feature"],
            "kernel.enabledmodule"
        );
        assert_eq!(
            gpu.objects[1],
            json!({
                "apiVersion": "deviceplugin.intel.com/v1",
                "kind": "GpuDevicePlugin",
                "metadata": {"name": "kiti-intel-gpu"},
                "spec": {
                    "image": INTEL_GPU_PLUGIN_IMAGE,
                    "sharedDevNum": 4,
                    "enableMonitoring": true,
                    "nodeSelector": {INTEL_GPU_LABEL: "true"},
                },
            })
        );
        let custom = intel_gpu_objects(
            &ext("gpu: {intel: {nodeSelector: {gpu: 'yes'}}}")
                .gpu
                .unwrap()
                .intel
                .unwrap(),
        );
        assert_eq!(custom[1]["spec"]["nodeSelector"], json!({"gpu": "yes"}));
        assert_eq!(custom[1]["spec"]["sharedDevNum"], 1);
    }

    #[test]
    fn set_names_cover_every_set() {
        for s in object_sets(&ext(ALL), str::to_owned) {
            assert!(SET_NAMES.contains(&s.name));
        }
    }

    #[test]
    fn catalog_mirrors_the_gpu_plugin_image() {
        let catalog = include_str!("../../../data/catalog/services.yaml");
        assert!(catalog.contains(INTEL_GPU_PLUGIN_IMAGE));
        for svc in services(&ext(ALL)) {
            assert!(catalog.contains(&format!("- name: {svc}\n")), "{svc}");
        }
    }
}

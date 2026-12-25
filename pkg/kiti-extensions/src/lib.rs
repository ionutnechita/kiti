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

use kiti_api::v1alpha1::{
    Extensions, IntelGpu, IpamRoute, Sriov, SriovCapability, SriovDeviceType, SriovIpam,
    SriovLinkState, SriovNetwork,
};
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
/// Label namespace of the Intel GPU labels the rendered `NodeFeatureRule`
/// adds (`gpu.intel.com/device-id.<class>-<device>.present|count`), for
/// pods that need a particular GPU model.
pub const INTEL_GPU_LABEL_NS: &str = "gpu.intel.com";
/// Label on nodes running a real-time (`PREEMPT_RT`) kernel.
pub const RT_KERNEL_LABEL: &str = "kiti.dev/rt-kernel";

/// Every object set an extension can render, so that sets of removed
/// extensions can be pruned.
pub const SET_NAMES: &[&str] = &["sriov", "gpu", "nfd"];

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

/// Values the extensions need for their services, merged under the kit's
/// own values for the same service (and applied only when it is deployed).
pub fn service_values(ext: &Extensions) -> Vec<(&'static str, Value)> {
    let mut nfd = Map::new();
    if ext.gpu.as_ref().is_some_and(|g| g.intel.is_some()) {
        nfd.insert(
            "master".into(),
            json!({"extraLabelNs": [INTEL_GPU_LABEL_NS]}),
        );
    }
    if rt_kernel(ext) {
        // The worker reads only these kernel options; the first four are
        // its defaults.
        nfd.insert(
            "worker".into(),
            json!({"config": {"sources": {"kernel": {"configOpts": [
                "NO_HZ", "NO_HZ_IDLE", "NO_HZ_FULL", "PREEMPT", "PREEMPT_RT", "PREEMPT_RT_FULL",
            ]}}}}),
        );
    }
    if nfd.is_empty() {
        Vec::new()
    } else {
        vec![(NODE_FEATURE_DISCOVERY, Value::Object(nfd))]
    }
}

/// Whether Node Feature Discovery, when deployed, gets the real-time kernel
/// rule (on by default).
fn rt_kernel(ext: &Extensions) -> bool {
    ext.node_feature_discovery
        .as_ref()
        .is_none_or(|n| n.rt_kernel)
}

/// The extensions' custom resources. `namespace_of` maps a service name to
/// the namespace it is deployed in, empty when it is not deployed.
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
    if rt_kernel(ext) && !namespace_of(NODE_FEATURE_DISCOVERY).is_empty() {
        out.push(ObjectSet {
            name: "nfd",
            after: vec![NODE_FEATURE_DISCOVERY],
            objects: vec![rt_kernel_rule()],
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
            "spec": sriov_network_spec(n),
        }));
    }
    out
}

/// The `SriovNetwork` spec. `ipam` and `capabilities` are JSON strings, as
/// the operator copies them into the CNI configuration.
fn sriov_network_spec(n: &SriovNetwork) -> Value {
    let mut spec = json!({
        "resourceName": n.resource_name,
        "networkNamespace": n.namespace,
    });
    if let Some(ipam) = &n.ipam {
        spec["ipam"] = json!(ipam_config(ipam).to_string());
    }
    if let Some(v) = n.vlan {
        spec["vlan"] = json!(v);
    }
    if let Some(q) = n.vlan_qos {
        spec["vlanQoS"] = json!(q);
    }
    let on_off = |b: bool| if b { "on" } else { "off" };
    if let Some(b) = n.spoof_chk {
        spec["spoofChk"] = json!(on_off(b));
    }
    if let Some(b) = n.trust {
        spec["trust"] = json!(on_off(b));
    }
    if let Some(l) = n.link_state {
        spec["linkState"] = json!(match l {
            SriovLinkState::Auto => "auto",
            SriovLinkState::Enable => "enable",
            SriovLinkState::Disable => "disable",
        });
    }
    if !n.capabilities.is_empty() {
        let caps: Map<String, Value> = n
            .capabilities
            .iter()
            .map(|c| {
                let name = match c {
                    SriovCapability::Mac => "mac",
                    SriovCapability::Ips => "ips",
                };
                (name.to_owned(), json!(true))
            })
            .collect();
        spec["capabilities"] = json!(Value::Object(caps).to_string());
    }
    spec
}

/// The CNI `ipam` object of a network.
pub fn ipam_config(ipam: &SriovIpam) -> Value {
    fn routes(r: &[IpamRoute]) -> Value {
        r.iter()
            .map(|r| {
                let mut o = json!({"dst": r.dst});
                if let Some(gw) = r.gw {
                    o["gw"] = json!(gw);
                }
                o
            })
            .collect()
    }
    let mut out = match ipam {
        SriovIpam::Raw(r) => return Value::Object(r.config.clone()),
        SriovIpam::HostLocal(h) => {
            let mut o = json!({"type": "host-local", "subnet": h.subnet});
            if let Some(a) = h.range_start {
                o["rangeStart"] = json!(a);
            }
            if let Some(a) = h.range_end {
                o["rangeEnd"] = json!(a);
            }
            if let Some(g) = h.gateway {
                o["gateway"] = json!(g);
            }
            if !h.routes.is_empty() {
                o["routes"] = routes(&h.routes);
            }
            o
        }
        SriovIpam::Whereabouts(w) => {
            let mut o = json!({"type": "whereabouts", "range": w.range});
            if !w.exclude.is_empty() {
                o["exclude"] = json!(w.exclude);
            }
            if let Some(g) = w.gateway {
                o["gateway"] = json!(g);
            }
            if !w.routes.is_empty() {
                o["routes"] = routes(&w.routes);
            }
            o
        }
    };
    if let Value::Object(m) = &mut out {
        m.sort_keys();
    }
    out
}

/// A `NodeFeatureRule` labelling nodes whose kernel is real-time (built
/// with `CONFIG_PREEMPT_RT`, or with `-rt` in its release: `6.8.0-rt8`)
/// `kiti.dev/rt-kernel=true`, and every other node `=false`.
pub fn rt_kernel_rule() -> Value {
    // The second rule matches when the first did not set its var.
    const VAR: &str = "kiti-rt-kernel";
    json!({
        "apiVersion": "nfd.k8s-sigs.io/v1alpha1",
        "kind": "NodeFeatureRule",
        "metadata": {"name": "kiti-rt-kernel"},
        "spec": {"rules": [{
            "name": "kiti.rt-kernel",
            "labels": {RT_KERNEL_LABEL: "true"},
            "vars": {VAR: "true"},
            "matchAny": [
                {"matchFeatures": [{"feature": "kernel.config", "matchExpressions": {
                    "PREEMPT_RT": {"op": "In", "value": ["true", "y"]},
                }}]},
                {"matchFeatures": [{"feature": "kernel.config", "matchExpressions": {
                    "PREEMPT_RT_FULL": {"op": "In", "value": ["true", "y"]},
                }}]},
                {"matchFeatures": [{"feature": "kernel.version", "matchExpressions": {
                    "full": {"op": "InRegexp", "value": ["-rt"]},
                }}]},
            ],
        }, {
            "name": "kiti.rt-kernel.absent",
            "labels": {RT_KERNEL_LABEL: "false"},
            "matchFeatures": [{"feature": "rule.matched", "matchExpressions": {
                VAR: {"op": "DoesNotExist"},
            }}],
        }]},
    })
}

/// A `NodeFeatureRule` labelling nodes with an Intel GPU driven by `i915`
/// or `xe` (display class, or processing-accelerator class with `xe`) and
/// each GPU model with its count, and the `GpuDevicePlugin` running on
/// them (or on `nodeSelector`). Both are cluster-scoped. The rules follow
/// the operator's own (`deployments/nfd/overlays/node-feature-rules`).
pub fn intel_gpu_objects(g: &IntelGpu) -> Vec<Value> {
    let pci = |classes: &[&str]| {
        json!({"feature": "pci.device", "matchExpressions": {
            "vendor": {"op": "In", "value": ["8086"]},
            "class": {"op": "In", "value": classes},
        }})
    };
    let gpu_with = |source: &str| {
        json!({"matchFeatures": [
            pci(&["0300", "0380"]),
            {"feature": source, "matchName": {"op": "In", "value": ["i915", "xe"]}},
        ]})
    };
    let accelerator_with = |source: &str| {
        let mut dev = pci(&["1200"]);
        dev["matchExpressions"]["device"] = json!({"op": "In", "value": [
            "674c", "674d", "674e", "674f", "6750", "6751",
        ]});
        json!({"matchFeatures": [
            dev,
            {"feature": source, "matchExpressions": {"xe": {"op": "Exists"}}},
        ]})
    };
    let count = |class: &str| {
        json!({
            "name": format!("intel.gpu.count.{class}"),
            "labelsTemplate": format!(
                "{INTEL_GPU_LABEL_NS}/device-id.{class}-{{{{ (index .pci.device 0).device }}}}.count={{{{ len .pci.device }}}}"
            ),
            "matchFeatures": [pci(&[class])],
        })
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
            "spec": {"rules": [
                {
                    "name": "intel.gpu",
                    "labels": {INTEL_GPU_LABEL: "true"},
                    // `enabledmodule` covers OSes without `modules.builtin`.
                    "matchAny": [
                        gpu_with("kernel.loadedmodule"),
                        gpu_with("kernel.enabledmodule"),
                        accelerator_with("kernel.loadedmodule"),
                        accelerator_with("kernel.enabledmodule"),
                    ],
                },
                {
                    "name": "intel.gpu.device-id",
                    "labelsTemplate": format!(
                        "{{{{ range .pci.device }}}}{INTEL_GPU_LABEL_NS}/device-id.{{{{ .class }}}}-{{{{ .device }}}}.present=true\n{{{{ end }}}}"
                    ),
                    "matchFeatures": [pci(&["0300", "0380"])],
                },
                count("0300"),
                count("0380"),
            ]},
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
            ["sriov", "gpu", "nfd"]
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
        let rules = rule["spec"]["rules"].as_array().unwrap();
        assert_eq!(
            rules[0]["matchAny"][2]["matchFeatures"][1]["matchExpressions"],
            json!({"xe": {"op": "Exists"}})
        );
        assert_eq!(
            rules[1]["labelsTemplate"],
            "{{ range .pci.device }}gpu.intel.com/device-id.{{ .class }}-{{ .device }}.present=true\n{{ end }}"
        );
        assert_eq!(
            rules[2]["labelsTemplate"],
            "gpu.intel.com/device-id.0300-{{ (index .pci.device 0).device }}.count={{ len .pci.device }}"
        );
        assert_eq!(
            rules[3]["matchFeatures"][0]["matchExpressions"]["class"]["value"],
            json!(["0380"])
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
    fn sriov_network_options() {
        let sriov = ext("
sriov:
  policies: [{name: p, resourceName: vf, numVfs: 1, nicSelector: {pfNames: [e0]}}]
  networks:
    - name: a
      namespace: apps
      resourceName: vf
      vlan: 100
      vlanQos: 3
      spoofChk: false
      trust: true
      linkState: enable
      capabilities: [mac, ips]
      ipam:
        type: host-local
        subnet: 10.56.217.0/24
        rangeStart: 10.56.217.171
        rangeEnd: 10.56.217.181
        gateway: 10.56.217.1
        routes: [{dst: 0.0.0.0/0}]
    - {name: b, namespace: apps, resourceName: vf, ipam: {type: whereabouts, range: 10.1.0.0/24, exclude: [10.1.0.0/28]}}
    - {name: c, namespace: apps, resourceName: vf, ipam: {type: raw, config: {type: static, addresses: [{address: 10.2.0.5/24}]}}}
")
        .sriov
        .unwrap();
        let objs = sriov_objects(&sriov, "op");
        let first = &objs[2]["spec"];
        assert_eq!(first["vlan"], 100);
        assert_eq!(first["vlanQoS"], 3);
        assert_eq!(first["spoofChk"], "off");
        assert_eq!(first["trust"], "on");
        assert_eq!(first["linkState"], "enable");
        assert_eq!(first["capabilities"], r#"{"ips":true,"mac":true}"#);
        let ipam: Value = serde_json::from_str(first["ipam"].as_str().unwrap()).unwrap();
        assert_eq!(
            ipam,
            json!({"type": "host-local", "subnet": "10.56.217.0/24",
                   "rangeStart": "10.56.217.171", "rangeEnd": "10.56.217.181",
                   "gateway": "10.56.217.1", "routes": [{"dst": "0.0.0.0/0"}]})
        );
        let wb: Value = serde_json::from_str(objs[3]["spec"]["ipam"].as_str().unwrap()).unwrap();
        assert_eq!(
            wb,
            json!({"type": "whereabouts", "range": "10.1.0.0/24", "exclude": ["10.1.0.0/28"]})
        );
        let raw: Value = serde_json::from_str(objs[4]["spec"]["ipam"].as_str().unwrap()).unwrap();
        assert_eq!(raw["type"], "static");
        // Unset options stay unset (the operator's defaults).
        assert!(objs[3]["spec"].get("vlan").is_none() && objs[3]["spec"].get("trust").is_none());
    }

    #[test]
    fn rt_kernel_rule_when_nfd_is_deployed() {
        let deployed = |_: &str| "ns".to_owned();
        let absent = |_: &str| String::new();
        let names = |e: &Extensions, f: &dyn Fn(&str) -> String| {
            object_sets(e, f).iter().map(|s| s.name).collect::<Vec<_>>()
        };
        assert_eq!(names(&Extensions::default(), &deployed), ["nfd"]);
        assert!(names(&Extensions::default(), &absent).is_empty());
        assert!(names(&ext("nodeFeatureDiscovery: {rtKernel: false}"), &deployed).is_empty());
        let rule = rt_kernel_rule();
        assert_eq!(rule["spec"]["rules"][0]["labels"][RT_KERNEL_LABEL], "true");
        assert_eq!(
            rule["spec"]["rules"][0]["matchAny"][2]["matchFeatures"][0]["feature"],
            "kernel.version"
        );
        let other = &rule["spec"]["rules"][1];
        assert_eq!(other["labels"][RT_KERNEL_LABEL], "false");
        assert_eq!(
            other["matchFeatures"][0]["matchExpressions"],
            json!({"kiti-rt-kernel": {"op": "DoesNotExist"}})
        );
        assert_eq!(rule["spec"]["rules"][0]["vars"]["kiti-rt-kernel"], "true");
        // The worker must read PREEMPT_RT for the rule to match.
        let v = service_values(&Extensions::default());
        assert_eq!(v[0].0, NODE_FEATURE_DISCOVERY);
        assert!(
            v[0].1["worker"]["config"]["sources"]["kernel"]["configOpts"]
                .as_array()
                .unwrap()
                .contains(&json!("PREEMPT_RT"))
        );
        assert!(v[0].1.get("master").is_none());
        let gpu = service_values(&ext("gpu: {intel: {}}"));
        assert_eq!(
            gpu[0].1["master"]["extraLabelNs"],
            json!([INTEL_GPU_LABEL_NS])
        );
        assert!(service_values(&ext("nodeFeatureDiscovery: {rtKernel: false}")).is_empty());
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

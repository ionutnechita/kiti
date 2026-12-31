// SPDX-License-Identifier: Apache-2.0
//! Files kiti writes on the nodes and the kubeadm configurations. Pure
//! functions, so every byte is unit-tested.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::net::IpAddr;

use kiti_api::v1alpha1::{Extensions, KubeadmCluster, Node, Role};
use serde_json::{Value, json};

use crate::KubeadmError;

pub(crate) const CRI_SOCKET: &str = "unix:///run/containerd/containerd.sock";
/// kiti's own files on the nodes (kubeadm configurations, version marker).
pub(crate) const KITI_DIR: &str = "/etc/kiti/kubeadm";
pub(crate) const INIT_CONFIG: &str = "/etc/kiti/kubeadm/init.yaml";
pub(crate) const JOIN_CONFIG: &str = "/etc/kiti/kubeadm/join.yaml";
/// Kubernetes version installed by kiti.
pub(crate) const VERSION_FILE: &str = "/etc/kiti/kubeadm/version";
/// On a node from before `kubeadm init`/`join` until it succeeded.
pub(crate) const STARTED_FILE: &str = "/etc/kiti/kubeadm/started";
/// On a node from before a change that needs containerd or the kubelet
/// restarted until they were.
pub(crate) const RESTART_FILE: &str = "/etc/kiti/kubeadm/restart-pending";
pub(crate) const CONTAINERD_CONFIG: &str = "/etc/containerd/config.toml";
pub(crate) const KUBELET_UNIT: &str = "/etc/systemd/system/kubelet.service";
pub(crate) const KUBELET_DROPIN: &str = "/etc/systemd/system/kubelet.service.d/10-kubeadm.conf";
pub(crate) const CRICTL_CONFIG: &str = "/etc/crictl.yaml";
pub(crate) const MODULES_FILE: &str = "/etc/modules-load.d/kiti-kubeadm.conf";
pub(crate) const SYSCTL_FILE: &str = "/etc/sysctl.d/99-kiti-kubeadm.conf";
pub(crate) const API_PORT: u16 = 6443;

/// Kernel modules kubelet networking needs.
pub(crate) const MODULES: &[&str] = &["overlay", "br_netfilter"];
/// `(key, value)` sysctls kubelet networking needs.
pub(crate) const SYSCTLS: &[(&str, &str)] = &[
    ("net.ipv4.ip_forward", "1"),
    ("net.bridge.bridge-nf-call-iptables", "1"),
];

pub(crate) fn modules_file() -> String {
    let mut s = String::from("# Written by kiti.\n");
    for m in MODULES {
        s.push_str(m);
        s.push('\n');
    }
    s
}

pub(crate) fn sysctl_file() -> String {
    let mut s = String::from("# Written by kiti.\n");
    for (k, v) in SYSCTLS {
        let _ = writeln!(s, "{k} = {v}");
    }
    s
}

/// containerd 2.x configuration: systemd cgroups, the pause image kubeadm
/// expects, registry mirrors from `certs.d`.
pub(crate) fn containerd_config(pause_image: &str) -> String {
    format!(
        "# Written by kiti.
version = 3

[plugins.'io.containerd.cri.v1.images']
  [plugins.'io.containerd.cri.v1.images'.pinned_images]
    sandbox = {pause}
  [plugins.'io.containerd.cri.v1.images'.registry]
    config_path = {certs_d}

[plugins.'io.containerd.cri.v1.runtime'.containerd.runtimes.runc]
  runtime_type = 'io.containerd.runc.v2'
  [plugins.'io.containerd.cri.v1.runtime'.containerd.runtimes.runc.options]
    SystemdCgroup = true
",
        pause = toml_str(pause_image),
        certs_d = toml_str(kiti_day0::CERTS_D),
    )
}

fn toml_str(s: &str) -> String {
    serde_json::to_string(s).expect("string serializes")
}

pub(crate) const KUBELET_UNIT_TEXT: &str = "[Unit]
Description=kubelet: The Kubernetes Node Agent
Documentation=https://kubernetes.io/docs/
Wants=network-online.target containerd.service
After=network-online.target containerd.service

[Service]
ExecStart=/usr/local/bin/kubelet
Restart=always
StartLimitInterval=0
RestartSec=10

[Install]
WantedBy=multi-user.target
";

pub(crate) const KUBELET_DROPIN_TEXT: &str = "# Written by kiti.
[Service]
Environment=\"KUBELET_KUBECONFIG_ARGS=--bootstrap-kubeconfig=/etc/kubernetes/bootstrap-kubelet.conf --kubeconfig=/etc/kubernetes/kubelet.conf\"
Environment=\"KUBELET_CONFIG_ARGS=--config=/var/lib/kubelet/config.yaml\"
EnvironmentFile=-/var/lib/kubelet/kubeadm-flags.env
EnvironmentFile=-/etc/default/kubelet
ExecStart=
ExecStart=/usr/local/bin/kubelet $KUBELET_KUBECONFIG_ARGS $KUBELET_CONFIG_ARGS $KUBELET_KUBEADM_ARGS $KUBELET_EXTRA_ARGS
";

pub(crate) fn crictl_config() -> String {
    format!("runtime-endpoint: {CRI_SOCKET}\nimage-endpoint: {CRI_SOCKET}\n")
}

/// `host:port` for an address (IPv6 bracketed).
pub(crate) fn host_port(ip: IpAddr, port: u16) -> String {
    match ip {
        IpAddr::V4(a) => format!("{a}:{port}"),
        IpAddr::V6(a) => format!("[{a}]:{port}"),
    }
}

/// Secrets of the kubeadm configurations.
#[derive(Clone)]
pub(crate) struct JoinSecrets {
    /// Bootstrap token `id.secret`.
    pub token: String,
    /// 64 hex characters encrypting the uploaded control-plane certificates.
    pub certificate_key: String,
}

impl std::fmt::Debug for JoinSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JoinSecrets(<redacted>)")
    }
}

fn node_registration(spec: &KubeadmCluster, node: &Node) -> Value {
    let mut reg = json!({
        "name": node.name,
        "criSocket": CRI_SOCKET,
        "kubeletExtraArgs": [{"name": "node-ip", "value": node.address.to_string()}],
    });
    if !spec.ignore_preflight_errors.is_empty() {
        reg["ignorePreflightErrors"] = json!(spec.ignore_preflight_errors);
    }
    if node.has_role(Role::ControlPlane) && node.has_role(Role::Worker) {
        // Schedulable control plane: no NoSchedule taint.
        reg["taints"] = json!([]);
    }
    reg
}

fn merge(base: &mut Value, extra: &BTreeMap<String, Value>) {
    if let Value::Object(m) = base {
        for (k, v) in extra {
            m.insert(k.clone(), v.clone());
        }
    }
}

fn to_yaml_docs(docs: &[Value]) -> Result<String, KubeadmError> {
    let mut out = String::new();
    for d in docs {
        out.push_str("---\n");
        out.push_str(&serde_norway::to_string(d).map_err(|e| KubeadmError::Render(e.to_string()))?);
    }
    Ok(out)
}

/// Address clients and joining nodes use for the API server.
pub(crate) fn endpoint(spec: &KubeadmCluster, init: &Node) -> IpAddr {
    spec.control_plane_endpoint.unwrap_or(init.address)
}

/// `spec` with the `KubeletConfiguration` fields of `ext` (CPU manager);
/// the kit's own `kubelet` fields win.
pub(crate) fn with_extensions(spec: &KubeadmCluster, ext: &Extensions) -> KubeadmCluster {
    let mut spec = spec.clone();
    for (k, v) in ext.kubelet_config() {
        spec.kubelet.entry(k).or_insert(v);
    }
    spec
}

/// `InitConfiguration`, `ClusterConfiguration`, `KubeletConfiguration` and
/// `KubeProxyConfiguration` for `kubeadm init --config`. Contains the
/// join secrets: write 0600.
pub(crate) fn init_config(
    spec: &KubeadmCluster,
    version: &str,
    init: &Node,
    control_planes: &[&Node],
    secrets: &JoinSecrets,
) -> Result<String, KubeadmError> {
    let api = endpoint(spec, init);
    let mut sans: Vec<String> = vec![api.to_string()];
    for n in control_planes {
        let a = n.address.to_string();
        if !sans.contains(&a) {
            sans.push(a);
        }
    }
    let init_cfg = json!({
        "apiVersion": "kubeadm.k8s.io/v1beta4",
        "kind": "InitConfiguration",
        "bootstrapTokens": [{
            "token": secrets.token,
            "ttl": "1h0m0s",
            "usages": ["signing", "authentication"],
            "groups": ["system:bootstrappers:kubeadm:default-node-token"],
        }],
        "certificateKey": secrets.certificate_key,
        "localAPIEndpoint": {"advertiseAddress": init.address.to_string(), "bindPort": API_PORT},
        "nodeRegistration": node_registration(spec, init),
    });
    let cluster_cfg = json!({
        "apiVersion": "kubeadm.k8s.io/v1beta4",
        "kind": "ClusterConfiguration",
        "kubernetesVersion": version,
        "controlPlaneEndpoint": host_port(api, API_PORT),
        "networking": {
            "podSubnet": spec.network.pod_cidr,
            "serviceSubnet": spec.network.service_cidr,
        },
        "apiServer": {"certSANs": sans},
    });
    let mut kubelet = json!({
        "apiVersion": "kubelet.config.k8s.io/v1beta1",
        "kind": "KubeletConfiguration",
        "cgroupDriver": "systemd",
    });
    merge(&mut kubelet, &spec.kubelet);
    let mut docs = vec![init_cfg, cluster_cfg, kubelet];
    if !spec.kube_proxy.is_empty() {
        let mut proxy = json!({
            "apiVersion": "kubeproxy.config.k8s.io/v1alpha1",
            "kind": "KubeProxyConfiguration",
        });
        merge(&mut proxy, &spec.kube_proxy);
        docs.push(proxy);
    }
    to_yaml_docs(&docs)
}

/// `JoinConfiguration` for `kubeadm join --config` (control plane when
/// `node` has that role). Contains the join secrets: write 0600.
pub(crate) fn join_config(
    spec: &KubeadmCluster,
    node: &Node,
    api_server: &str,
    ca_cert_hash: &str,
    secrets: &JoinSecrets,
) -> Result<String, KubeadmError> {
    let mut join = json!({
        "apiVersion": "kubeadm.k8s.io/v1beta4",
        "kind": "JoinConfiguration",
        "discovery": {
            "bootstrapToken": {
                "apiServerEndpoint": api_server,
                "token": secrets.token,
                "caCertHashes": [ca_cert_hash],
            },
        },
        "nodeRegistration": node_registration(spec, node),
    });
    if node.has_role(Role::ControlPlane) {
        join["controlPlane"] = json!({
            "localAPIEndpoint": {"advertiseAddress": node.address.to_string(), "bindPort": API_PORT},
            "certificateKey": secrets.certificate_key,
        });
    }
    to_yaml_docs(&[join])
}

/// Minimal `InitConfiguration` for `kubeadm init phase upload-certs` on
/// any control-plane node. Contains the certificate key: write 0600.
pub(crate) fn upload_certs_config(
    node: &Node,
    version: &str,
    secrets: &JoinSecrets,
) -> Result<String, KubeadmError> {
    to_yaml_docs(&[
        json!({
        "apiVersion": "kubeadm.k8s.io/v1beta4",
        "kind": "InitConfiguration",
        "certificateKey": secrets.certificate_key,
        "localAPIEndpoint": {"advertiseAddress": node.address.to_string(), "bindPort": API_PORT},
        "nodeRegistration": {"name": node.name, "criSocket": CRI_SOCKET},
        }),
        // An explicit version keeps kubeadm from asking dl.k8s.io.
        json!({
            "apiVersion": "kubeadm.k8s.io/v1beta4",
            "kind": "ClusterConfiguration",
            "kubernetesVersion": version,
        }),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, ip: &str, roles: &[Role]) -> Node {
        Node {
            name: name.into(),
            address: ip.parse().unwrap(),
            mac: None,
            roles: roles.iter().copied().collect(),
            ssh: None,
            bmc: None,
            labels: BTreeMap::new(),
        }
    }

    fn spec() -> KubeadmCluster {
        serde_norway::from_str("{}").unwrap()
    }

    fn secrets() -> JoinSecrets {
        JoinSecrets {
            token: "abcdef.0123456789abcdef".into(),
            certificate_key: "00".repeat(32),
        }
    }

    fn docs(yaml: &str) -> Vec<Value> {
        yaml.split("---\n")
            .filter(|d| !d.trim().is_empty())
            .map(|d| serde_norway::from_str(d).unwrap())
            .collect()
    }

    #[test]
    fn cpu_manager_reaches_kubelet_configuration() {
        let ext: Extensions = serde_json::from_value(json!({
            "cpuManager": {"policy": "static", "reservedCpus": "0"},
        }))
        .unwrap();
        let mut s = spec();
        s.kubelet.insert("reservedSystemCPUs".into(), json!("0-1"));
        let s = with_extensions(&s, &ext);
        let cp = node("cp-1", "10.0.0.11", &[Role::ControlPlane, Role::Etcd]);
        let d = docs(&init_config(&s, "v1.35.12", &cp, &[&cp], &secrets()).unwrap());
        assert_eq!(d[2]["kind"], "KubeletConfiguration");
        assert_eq!(d[2]["cpuManagerPolicy"], "static");
        // The kit's own kubelet fields win.
        assert_eq!(d[2]["reservedSystemCPUs"], "0-1");
        assert_eq!(with_extensions(&spec(), &Extensions::default()), spec());
    }

    #[test]
    fn init_configuration() {
        let mut s = spec();
        s.kubelet.insert("failSwapOn".into(), json!(false));
        s.kube_proxy
            .insert("conntrack".into(), json!({"maxPerCore": 0}));
        s.ignore_preflight_errors = vec!["Swap".into()];
        let cp = node("cp-1", "10.0.0.11", &[Role::ControlPlane, Role::Etcd]);
        let cp2 = node("cp-2", "10.0.0.12", &[Role::ControlPlane, Role::Worker]);
        let yaml = init_config(&s, "v1.34.13", &cp, &[&cp, &cp2], &secrets()).unwrap();
        let d = docs(&yaml);
        assert_eq!(d.len(), 4);
        assert_eq!(d[0]["kind"], "InitConfiguration");
        assert_eq!(d[0]["apiVersion"], "kubeadm.k8s.io/v1beta4");
        assert_eq!(d[0]["nodeRegistration"]["name"], "cp-1");
        assert_eq!(d[0]["nodeRegistration"]["criSocket"], CRI_SOCKET);
        assert_eq!(
            d[0]["nodeRegistration"]["kubeletExtraArgs"][0],
            json!({"name": "node-ip", "value": "10.0.0.11"})
        );
        assert_eq!(
            d[0]["nodeRegistration"]["ignorePreflightErrors"],
            json!(["Swap"])
        );
        assert!(d[0]["nodeRegistration"].get("taints").is_none());
        assert_eq!(
            d[0]["bootstrapTokens"][0]["token"],
            "abcdef.0123456789abcdef"
        );
        assert_eq!(d[1]["kubernetesVersion"], "v1.34.13");
        assert_eq!(d[1]["controlPlaneEndpoint"], "10.0.0.11:6443");
        assert_eq!(d[1]["networking"]["podSubnet"], "10.42.0.0/16");
        assert_eq!(d[1]["networking"]["serviceSubnet"], "10.43.0.0/16");
        assert_eq!(
            d[1]["apiServer"]["certSANs"],
            json!(["10.0.0.11", "10.0.0.12"])
        );
        assert_eq!(d[2]["cgroupDriver"], "systemd");
        assert_eq!(d[2]["failSwapOn"], false);
        assert_eq!(d[3]["kind"], "KubeProxyConfiguration");
        assert_eq!(d[3]["conntrack"]["maxPerCore"], 0);
    }

    #[test]
    fn endpoint_override_and_no_proxy_doc() {
        let mut s = spec();
        s.control_plane_endpoint = Some("fd00::10".parse().unwrap());
        let cp = node("cp-1", "fd00::11", &[Role::ControlPlane, Role::Worker]);
        let d = docs(&init_config(&s, "v1.35.12", &cp, &[&cp], &secrets()).unwrap());
        assert_eq!(d.len(), 3);
        assert_eq!(d[1]["controlPlaneEndpoint"], "[fd00::10]:6443");
        assert_eq!(
            d[1]["apiServer"]["certSANs"],
            json!(["fd00::10", "fd00::11"])
        );
        assert_eq!(d[0]["nodeRegistration"]["taints"], json!([]));
    }

    #[test]
    fn join_configurations() {
        let s = spec();
        let w = node("w-1", "10.0.0.21", &[Role::Worker]);
        let d = docs(&join_config(&s, &w, "10.0.0.11:6443", "sha256:ab", &secrets()).unwrap());
        assert_eq!(d[0]["kind"], "JoinConfiguration");
        let bt = &d[0]["discovery"]["bootstrapToken"];
        assert_eq!(bt["apiServerEndpoint"], "10.0.0.11:6443");
        assert_eq!(bt["caCertHashes"], json!(["sha256:ab"]));
        assert!(d[0].get("controlPlane").is_none());
        let cp = node("cp-2", "10.0.0.12", &[Role::ControlPlane]);
        let d = docs(&join_config(&s, &cp, "10.0.0.11:6443", "sha256:ab", &secrets()).unwrap());
        assert_eq!(d[0]["controlPlane"]["certificateKey"], "00".repeat(32));
        assert_eq!(
            d[0]["controlPlane"]["localAPIEndpoint"]["advertiseAddress"],
            "10.0.0.12"
        );
    }

    #[test]
    fn node_files() {
        let c = containerd_config("registry.k8s.io/pause:3.10.1");
        assert!(c.contains("version = 3"));
        assert!(c.contains("sandbox = \"registry.k8s.io/pause:3.10.1\""));
        assert!(c.contains("config_path = \"/etc/containerd/certs.d\""));
        assert!(c.contains("SystemdCgroup = true"));
        assert_eq!(
            modules_file(),
            "# Written by kiti.\noverlay\nbr_netfilter\n"
        );
        assert!(sysctl_file().contains("net.bridge.bridge-nf-call-iptables = 1\n"));
        assert!(
            KUBELET_DROPIN_TEXT
                .contains("ExecStart=\nExecStart=/usr/local/bin/kubelet $KUBELET_KUBECONFIG_ARGS")
        );
        assert!(format!("{:?}", secrets()).contains("redacted"));
    }
}

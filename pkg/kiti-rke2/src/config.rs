// SPDX-License-Identifier: Apache-2.0
//! Files kiti writes on every node: `config.yaml`, `registries.yaml`.

use std::net::IpAddr;

use kiti_api::v1alpha1::{Extensions, Node, Rke2Cluster, Rke2Cni, Role};
use kiti_day0::RegistryAccess;
use secrecy::{ExposeSecret, SecretString};
use serde_json::{Map, Value, json};

pub(crate) const CONFIG_DIR: &str = "/etc/rancher/rke2";
pub(crate) const CONFIG: &str = "/etc/rancher/rke2/config.yaml";
pub(crate) const REGISTRIES: &str = "/etc/rancher/rke2/registries.yaml";
pub(crate) const REGISTRY_CA: &str = "/etc/rancher/rke2/kiti-registry-ca.crt";
/// The admin kubeconfig RKE2 writes on servers.
pub(crate) const KUBECONFIG: &str = "/etc/rancher/rke2/rke2.yaml";
/// Where kiti keeps the uploaded tarball (re-uploaded only when its digest differs).
pub(crate) const STAGE_DIR: &str = "/var/lib/kiti/rke2";
/// On a node from before a change that needs RKE2 restarted until it was.
pub(crate) const RESTART_FILE: &str = "/var/lib/kiti/rke2/restart-pending";
/// Prefix the tarball is extracted into (`bin/`, `lib/systemd/system/`, `share/`).
pub(crate) const PREFIX: &str = "/usr/local";
pub(crate) const BIN: &str = "/usr/local/bin/rke2";
pub(crate) const KILLALL: &str = "/usr/local/bin/rke2-killall.sh";
pub(crate) const UNINSTALL: &str = "/usr/local/bin/rke2-uninstall.sh";

/// Keys kiti sets itself; `spec.cluster.config` must not override them.
pub const RESERVED_KEYS: &[&str] = &[
    "token",
    "server",
    "node-name",
    "node-ip",
    "cni",
    "cluster-cidr",
    "service-cidr",
];

/// RKE2 runs etcd and the control plane together on every server.
pub fn is_server(node: &Node) -> bool {
    node.has_role(Role::ControlPlane) || node.has_role(Role::Etcd)
}

pub(crate) fn unit(node: &Node) -> &'static str {
    if is_server(node) {
        "rke2-server"
    } else {
        "rke2-agent"
    }
}

/// `https://<addr>:<port>`, IPv6 bracketed.
pub(crate) fn url(addr: IpAddr, port: u16) -> String {
    match addr {
        IpAddr::V4(a) => format!("https://{a}:{port}"),
        IpAddr::V6(a) => format!("https://[{a}]:{port}"),
    }
}

fn cni_name(cni: Rke2Cni) -> &'static str {
    match cni {
        Rke2Cni::Canal => "canal",
        Rke2Cni::Calico => "calico",
        Rke2Cni::Cilium => "cilium",
        Rke2Cni::None => "none",
    }
}

/// `spec` with the kubelet flags of `ext` (CPU manager) appended to
/// `config.kubelet-arg`, after the kit's own.
pub(crate) fn with_extensions(spec: &Rke2Cluster, ext: &Extensions) -> Rke2Cluster {
    let mut spec = spec.clone();
    let args = ext.kubelet_args();
    if !args.is_empty() {
        let slot = spec
            .config
            .entry("kubelet-arg".into())
            .or_insert_with(|| json!([]));
        match slot {
            Value::Array(have) => have.extend(args.into_iter().map(Value::from)),
            other => {
                let mut all = vec![other.clone()];
                all.extend(args.into_iter().map(Value::from));
                *other = Value::Array(all);
            }
        }
    }
    spec
}

/// `spec` with `charts` (RKE2's packaged charts that a catalog service
/// replaces) added to `config.disable`, after the kit's own entries.
pub(crate) fn with_disabled(spec: Rke2Cluster, charts: &[&str]) -> Rke2Cluster {
    let mut spec = spec;
    if charts.is_empty() {
        return spec;
    }
    let slot = spec
        .config
        .entry("disable".into())
        .or_insert_with(|| json!([]));
    if !slot.is_array() {
        *slot = Value::Array(vec![slot.clone()]);
    }
    if let Value::Array(have) = slot {
        for c in charts {
            if !have.iter().any(|v| v.as_str() == Some(c)) {
                have.push(Value::from(*c));
            }
        }
    }
    spec
}

/// `/etc/rancher/rke2/config.yaml` for `node`. `init` is the address of the
/// first server for joining nodes, `None` on the first server itself.
/// `spec.config` is merged on top: lists are appended, other values replace
/// kiti's (reserved keys are rejected by validation and skipped here).
pub(crate) fn node_config(
    spec: &Rke2Cluster,
    node: &Node,
    init: Option<IpAddr>,
    token: &SecretString,
) -> Vec<u8> {
    let mut c = Map::new();
    c.insert("token".into(), json!(token.expose_secret()));
    if let Some(addr) = init {
        c.insert("server".into(), json!(url(addr, 9345)));
    }
    c.insert("node-name".into(), json!(node.name));
    c.insert("node-ip".into(), json!(node.address.to_string()));
    if !node.labels.is_empty() {
        let labels: Vec<_> = node
            .labels
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        c.insert("node-label".into(), json!(labels));
    }
    if is_server(node) {
        c.insert("tls-san".into(), json!([node.address.to_string()]));
        server_settings(spec, &mut c);
    }
    merge_config(spec, &mut c);
    yaml(&Value::Object(c))
}

/// What every server shares: the CNI and the cluster's networks.
fn server_settings(spec: &Rke2Cluster, c: &mut Map<String, Value>) {
    c.insert("cni".into(), json!(cni_name(spec.cni)));
    c.insert("cluster-cidr".into(), json!(spec.network.pod_cidr));
    c.insert("service-cidr".into(), json!(spec.network.service_cidr));
}

/// `spec.config` on top of `c`: lists appended, other values replaced,
/// reserved keys skipped.
fn merge_config(spec: &Rke2Cluster, c: &mut Map<String, Value>) {
    for (k, v) in &spec.config {
        if RESERVED_KEYS.contains(&k.as_str()) {
            continue;
        }
        match (c.get_mut(k), v) {
            (Some(Value::Array(have)), Value::Array(more)) => have.extend(more.iter().cloned()),
            _ => {
                c.insert(k.clone(), v.clone());
            }
        }
    }
}

/// `/etc/rancher/rke2/registries.yaml`: every mirrored upstream goes through
/// the Day-0 registry at `<registry>/<upstream>/<repository>`; the registry
/// itself is trusted (kiti CA) and logged in to. Contains the login: 0600.
pub(crate) fn registries(access: &RegistryAccess) -> Vec<u8> {
    let endpoint = format!("https://{}", access.host);
    let mut mirrors = Map::new();
    for up in access.mirrored_upstreams() {
        mirrors.insert(
            up.host,
            json!({
                "endpoint": [endpoint],
                "rewrite": { "^(.*)$": format!("{}/$1", up.prefix) },
            }),
        );
    }
    let mut cfg = Map::new();
    cfg.insert(
        "auth".into(),
        json!({
            "username": access.credentials.username,
            "password": access.credentials.password.expose_secret(),
        }),
    );
    if access.ca_pem.is_some() {
        cfg.insert("tls".into(), json!({ "ca_file": REGISTRY_CA }));
    }
    yaml(&json!({
        "mirrors": mirrors,
        "configs": { access.host.clone(): cfg },
    }))
}

/// What a node kiti does not install needs to join `server`
/// (`https://<first server>:9345`): its `config.yaml` with the token,
/// `registries.yaml` and the registry CA, then `rke2-agent` started;
/// `spec.config` goes in its `config.yaml` as on every node. With
/// `as_server`, it joins as a server: the CNI and the networks too, and
/// `rke2-server` is started.
pub(crate) fn join_instructions(
    spec: &Rke2Cluster,
    server: &str,
    token: &SecretString,
    access: &RegistryAccess,
    node_name: Option<&str>,
    as_server: bool,
) -> kiti_nodes::JoinInstructions {
    let mut c = Map::new();
    c.insert("server".into(), json!(server));
    c.insert("token".into(), json!(token.expose_secret()));
    if let Some(n) = node_name {
        c.insert("node-name".into(), json!(n));
    }
    if as_server {
        server_settings(spec, &mut c);
    }
    merge_config(spec, &mut c);
    let text = |b: Vec<u8>| String::from_utf8(b).expect("YAML is UTF-8");
    let file = |path: &str, content: String| kiti_nodes::JoinFile {
        path: path.to_owned(),
        mode: "0600".into(),
        content,
    };
    let mut files = vec![
        file(CONFIG, text(yaml(&Value::Object(c)))),
        file(REGISTRIES, text(registries(access))),
    ];
    if let Some(ca) = &access.ca_pem {
        files.push(file(REGISTRY_CA, String::from_utf8_lossy(ca).into_owned()));
    }
    let argv = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    kiti_nodes::JoinInstructions {
        provider: "rke2".into(),
        version: String::new(),
        files,
        commands: vec![argv(&[
            "systemctl",
            "enable",
            "--now",
            if as_server {
                "rke2-server"
            } else {
                "rke2-agent"
            },
        ])],
        expires: None,
        control_plane: as_server,
        warnings: Vec::new(),
    }
}

fn yaml(v: &Value) -> Vec<u8> {
    serde_norway::to_string(v)
        .expect("JSON values serialize")
        .into_bytes()
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use kiti_api::v1alpha1::ClusterNetwork;
    use kiti_registry::Credentials;

    use super::*;

    fn node(name: &str, addr: &str, roles: &[Role]) -> Node {
        Node {
            name: name.into(),
            address: addr.parse().unwrap(),
            mac: None,
            roles: roles.iter().copied().collect::<BTreeSet<_>>(),
            ssh: None,
            bmc: None,
            labels: BTreeMap::new(),
        }
    }

    fn spec() -> Rke2Cluster {
        Rke2Cluster {
            version: None,
            cni: Rke2Cni::Calico,
            network: ClusterNetwork::default(),
            token: None,
            config: BTreeMap::new(),
        }
    }

    fn parse(b: &[u8]) -> Value {
        serde_norway::from_slice(b).unwrap()
    }

    #[test]
    fn cpu_manager_reaches_kubelet_args() {
        let ext: Extensions = serde_json::from_value(json!({
            "cpuManager": {"policy": "static", "reservedCpus": "0-1"},
        }))
        .unwrap();
        let mut s = spec();
        s.config
            .insert("kubelet-arg".into(), json!(["fail-swap-on=false"]));
        let n = node("w-1", "10.0.0.21", &[Role::Worker]);
        let c = parse(&node_config(
            &with_extensions(&s, &ext),
            &n,
            None,
            &"t".to_owned().into(),
        ));
        assert_eq!(
            c["kubelet-arg"],
            json!([
                "fail-swap-on=false",
                "cpu-manager-policy=static",
                "reserved-cpus=0-1"
            ])
        );
        assert_eq!(with_extensions(&spec(), &Extensions::default()), spec());
    }

    #[test]
    fn disabled_charts_are_appended_once() {
        let mut s = spec();
        s.config
            .insert("disable".into(), json!(["rke2-ingress-nginx"]));
        let s = with_disabled(s, &["rke2-ingress-nginx", "rke2-metrics-server"]);
        assert_eq!(
            s.config["disable"],
            json!(["rke2-ingress-nginx", "rke2-metrics-server"])
        );
        assert_eq!(with_disabled(spec(), &[]), spec());
    }

    #[test]
    fn init_server_config() {
        let mut n = node("cp-1", "10.0.0.11", &[Role::ControlPlane, Role::Etcd]);
        n.labels.insert("zone".into(), "a".into());
        let mut s = spec();
        s.config
            .insert("kubelet-arg".into(), json!(["fail-swap-on=false"]));
        s.config
            .insert("tls-san".into(), json!(["api.example.com"]));
        s.config.insert("token".into(), json!("ignored"));
        s.config
            .insert("disable".into(), json!(["rke2-ingress-nginx"]));
        let c = parse(&node_config(&s, &n, None, &"t0k".to_owned().into()));
        assert_eq!(c["token"], "t0k");
        assert!(c.get("server").is_none());
        assert_eq!(c["node-name"], "cp-1");
        assert_eq!(c["node-ip"], "10.0.0.11");
        assert_eq!(c["node-label"], json!(["zone=a"]));
        assert_eq!(c["tls-san"], json!(["10.0.0.11", "api.example.com"]));
        assert_eq!(c["cni"], "calico");
        assert_eq!(c["cluster-cidr"], "10.42.0.0/16");
        assert_eq!(c["service-cidr"], "10.43.0.0/16");
        assert_eq!(c["kubelet-arg"], json!(["fail-swap-on=false"]));
        assert_eq!(c["disable"], json!(["rke2-ingress-nginx"]));
    }

    #[test]
    fn join_instructions_for_a_manual_agent() {
        let access = RegistryAccess {
            host: "10.0.0.1:9000".into(),
            ca_pem: Some(b"PEM".to_vec()),
            credentials: Credentials {
                username: "admin".into(),
                password: "pw".to_owned().into(),
            },
            backend: kiti_api::v1alpha1::RegistryBackend::Zot,
            upstream: kiti_day0::Upstream::default(),
            mirrors: std::collections::BTreeSet::new(),
            mirrors_file: None,
        };
        let mut sp = spec();
        sp.config
            .insert("disable".into(), json!(["rke2-ingress-nginx"]));
        sp.config.insert("token".into(), json!("ignored"));
        let j = join_instructions(
            &sp,
            "https://10.0.0.11:9345",
            &"t0k".to_owned().into(),
            &access,
            Some("edge-9"),
            false,
        );
        let c = parse(j.files[0].content.as_bytes());
        assert_eq!(j.files[0].path, CONFIG);
        assert_eq!(c["server"], "https://10.0.0.11:9345");
        assert_eq!(c["token"], "t0k");
        assert_eq!(c["node-name"], "edge-9");
        assert_eq!(j.files[1].path, REGISTRIES);
        assert_eq!(j.files[2].path, REGISTRY_CA);
        assert!(j.files.iter().all(|f| f.mode == "0600"));
        assert_eq!(j.commands, [["systemctl", "enable", "--now", "rke2-agent"]]);
        assert!(c.get("cni").is_none() && !j.control_plane);
        assert_eq!(c["disable"], json!(["rke2-ingress-nginx"]));

        let s = join_instructions(
            &sp,
            "https://10.0.0.11:9345",
            &"t0k".to_owned().into(),
            &access,
            None,
            true,
        );
        let c = parse(s.files[0].content.as_bytes());
        assert_eq!(c["server"], "https://10.0.0.11:9345");
        assert_eq!(c["token"], "t0k");
        assert_eq!(c["cni"], "calico");
        assert_eq!(c["cluster-cidr"], sp.network.pod_cidr);
        assert_eq!(c["service-cidr"], sp.network.service_cidr);
        assert_eq!(c["disable"], json!(["rke2-ingress-nginx"]));
        assert!(c.get("node-name").is_none() && c.get("node-ip").is_none());
        assert_eq!(
            s.commands,
            [["systemctl", "enable", "--now", "rke2-server"]]
        );
        assert!(s.control_plane);
    }

    #[test]
    fn agent_config_joins_init_node() {
        let n = node("w-1", "fd00::12", &[Role::Worker]);
        let init = "fd00::11".parse().unwrap();
        let out = node_config(&spec(), &n, Some(init), &"t".to_owned().into());
        let c = parse(&out);
        assert_eq!(c["server"], "https://[fd00::11]:9345");
        assert_eq!(c["node-ip"], "fd00::12");
        assert!(c.get("cni").is_none() && c.get("tls-san").is_none());
        // Deterministic: the same input renders the same bytes.
        assert_eq!(
            out,
            node_config(&spec(), &n, Some(init), &"t".to_owned().into())
        );
    }

    #[test]
    fn registries_rewrite_to_mirror_paths() {
        let access = RegistryAccess {
            host: "10.0.0.1:9000".into(),
            ca_pem: Some(b"PEM".to_vec()),
            credentials: Credentials {
                username: "admin".into(),
                password: "pw".to_owned().into(),
            },
            backend: kiti_api::v1alpha1::RegistryBackend::Zot,
            upstream: kiti_day0::Upstream::default(),
            mirrors: std::collections::BTreeSet::new(),
            mirrors_file: None,
        };
        let r = parse(&registries(&access));
        let docker = &r["mirrors"]["docker.io"];
        assert_eq!(docker["endpoint"], json!(["https://10.0.0.1:9000"]));
        assert_eq!(docker["rewrite"]["^(.*)$"], "docker.io/$1");
        assert_eq!(
            r["mirrors"]["registry.k8s.io"]["rewrite"]["^(.*)$"],
            "registry.k8s.io/$1"
        );
        assert_eq!(
            r["mirrors"].as_object().unwrap().len(),
            kiti_day0::MIRRORED_UPSTREAMS.len()
        );
        let cfg = &r["configs"]["10.0.0.1:9000"];
        assert_eq!(cfg["auth"]["username"], "admin");
        assert_eq!(cfg["auth"]["password"], "pw");
        assert_eq!(cfg["tls"]["ca_file"], REGISTRY_CA);
    }
}

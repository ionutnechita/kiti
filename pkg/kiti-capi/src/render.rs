// SPDX-License-Identifier: Apache-2.0
//! The workload cluster's objects in the management cluster (pure).
//!
//! - per node: a `BareMetalHost` (labelled with its role), its BMC
//!   credentials Secret and its static network data Secret;
//! - `Cluster` + `Metal3Cluster` (API endpoint = the kit's VIP);
//! - `RKE2ControlPlane` + `Metal3MachineTemplate` for control-plane nodes,
//!   `MachineDeployment` + `RKE2ConfigTemplate` + `Metal3MachineTemplate`
//!   for workers. RKE2 is installed air-gapped: a generated script fetches
//!   the tarball and `install.sh` from the Day-0 host and verifies both;
//!   images come through the Day-0 registry.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::net::IpAddr;

use kiti_api::v1alpha1::{Bmc, BootMode, CapiCluster, Metal3, Node, Rke2Cni, Role};
use kiti_day0::RegistryAccess;
use secrecy::{ExposeSecret, SecretString};
use serde_json::{Value, json};
use url::Url;

use crate::providers::KUBE_VIP_IMAGE;

pub const CLUSTER_LABEL: &str = "kiti.dev/cluster";
pub const ROLE_LABEL: &str = "kiti.dev/role";
/// Label CAPM3 matches a workload Node to its host by.
const UUID_LABEL: &str = "metal3.io/uuid={{ ds.meta_data.uuid }}";

const INFRA_GROUP: &str = "infrastructure.cluster.x-k8s.io";
const INFRA_VERSION: &str = "infrastructure.cluster.x-k8s.io/v1beta2";
const CAPI_VERSION: &str = "cluster.x-k8s.io/v1beta2";
const CP_VERSION: &str = "controlplane.cluster.x-k8s.io/v1beta2";
const BOOTSTRAP_VERSION: &str = "bootstrap.cluster.x-k8s.io/v1beta2";

/// Node files written by the bootstrap data.
const DAY0_CA: &str = "/etc/kiti/day0-ca.crt";
const FETCH_SCRIPT: &str = "/opt/kiti/fetch-rke2.sh";
const ARTIFACTS: &str = "/opt/rke2-artifacts";
const KUBE_VIP_MANIFEST: &str = "/var/lib/rancher/rke2/agent/pod-manifests/kube-vip.yaml";

/// The role a node is selected for: control plane (RKE2 server) or worker.
pub fn role(node: &Node) -> Role {
    if node.has_role(Role::ControlPlane) || node.has_role(Role::Etcd) {
        Role::ControlPlane
    } else {
        Role::Worker
    }
}

pub(crate) fn role_value(r: Role) -> &'static str {
    match r {
        Role::ControlPlane | Role::Etcd => "control-plane",
        Role::Worker => "worker",
    }
}

/// A file served by the Day-0 host and its sha256 (hex).
#[derive(Debug, Clone)]
pub struct Served {
    pub url: Url,
    pub sha256: String,
}

/// Everything the cluster objects are rendered from.
#[derive(Debug)]
pub struct Workload<'a> {
    pub name: &'a str,
    pub namespace: &'a str,
    pub spec: &'a CapiCluster,
    pub metal3: &'a Metal3,
    /// RKE2 release (`v1.35.12+rke2r1`).
    pub version: &'a str,
    /// OS image (raw) on the Day-0 HTTP server.
    pub image: Served,
    /// `rke2.linux-amd64.tar.gz` and `install.sh` on the Day-0 HTTP server.
    pub tarball: Served,
    pub install_sh: Served,
    /// CA the Day-0 HTTP server's certificate chains to.
    pub http_ca_pem: &'a str,
    pub registry: &'a RegistryAccess,
    pub ntp: &'a [String],
    pub control_planes: usize,
    pub workers: usize,
    /// Extra kubelet arguments for every node.
    pub kubelet_args: Vec<String>,
    /// RKE2 packaged charts a catalog service replaces
    /// (`Services::rke2_disabled_charts`).
    pub disabled_charts: Vec<&'static str>,
    /// Label prefixes CAPM3 copies from each host to its Node
    /// ([`label_sync_prefixes`]).
    pub label_sync_prefixes: Vec<String>,
    /// systemd drop-in with the kit's proxy for the RKE2 units (may hold
    /// the proxy login: shipped in a Secret).
    pub proxy_dropin: Option<SecretString>,
    /// Login users created on control-plane nodes ([`logins`]).
    pub cp_logins: Vec<Login>,
    /// Login users created on workers.
    pub worker_logins: Vec<Login>,
}

/// A login user created by cloud-init on the nodes of one role: the
/// nodes' `ssh.user`, with the public halves of their `ssh.key`s,
/// passwordless `sudo` and a locked password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Login {
    pub user: String,
    /// `ssh-<type> AAAA…` lines.
    pub keys: Vec<String>,
}

/// The login users of the nodes of role `r`. Nodes share their role's
/// bootstrap data, so every node of a role gets every user (and key) of
/// that role. `public_key` gives a node's public key, `None` when the node
/// has no `ssh.key`.
pub fn logins<'a>(
    nodes: impl IntoIterator<Item = &'a Node>,
    r: Role,
    mut public_key: impl FnMut(&Node) -> Option<String>,
) -> Vec<Login> {
    let mut users = BTreeMap::<String, Vec<String>>::new();
    for n in nodes.into_iter().filter(|n| role(n) == r) {
        let (Some(ssh), Some(key)) = (&n.ssh, public_key(n)) else {
            continue;
        };
        let keys = users.entry(ssh.user.clone()).or_default();
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    users
        .into_iter()
        .map(|(user, keys)| Login { user, keys })
        .collect()
}

/// Cloud-init `users` for `logins` (the RKE2 bootstrap's
/// `additionalUserData.config`), `None` when there are none.
fn login_user_data(logins: &[Login]) -> Option<String> {
    if logins.is_empty() {
        return None;
    }
    let users: Vec<Value> = logins
        .iter()
        .map(|l| {
            json!({
                "name": l.user,
                "shell": "/bin/bash",
                "lock_passwd": true,
                "sudo": "ALL=(ALL) NOPASSWD:ALL",
                "ssh_authorized_keys": l.keys,
            })
        })
        .collect();
    let mut doc = json!({"users": users});
    if logins.iter().any(|l| l.user == "root") {
        doc["disable_root"] = json!(false);
    }
    Some(serde_norway::to_string(&doc).expect("JSON values serialize"))
}

fn server_config(w: &Workload<'_>, vip: &str) -> Value {
    let mut c = json!({"cni": cni(w.spec.cni), "tlsSan": [vip]});
    // CAPM3 sets each Node's providerID (`metal3://…`) and gives up when
    // RKE2's own cloud controller got there first (`rke2://<node>`).
    c["disableComponents"] = json!({"kubernetesComponents": ["cloudController"]});
    if !w.disabled_charts.is_empty() {
        c["disableComponents"]["pluginComponents"] = json!(w.disabled_charts);
    }
    c
}

fn proxy_secret(name: &str) -> String {
    format!("{name}-proxy")
}

/// CAPM3 annotation on the `Metal3Cluster` listing the label prefixes it
/// keeps in sync from each `BareMetalHost` to its workload Node.
pub const LABEL_SYNC_ANNOTATION: &str = "metal3.io/metal3-label-sync-prefixes";

/// The prefixes (`example.com` of `example.com/zone`) of the kit's node
/// labels. Labels without a prefix cannot be synced by CAPM3; kiti sets
/// those (and every other kit label) on the Node once it is Ready.
pub fn label_sync_prefixes<'a>(nodes: impl IntoIterator<Item = &'a Node>) -> Vec<String> {
    let set: std::collections::BTreeSet<String> = nodes
        .into_iter()
        .flat_map(|n| n.labels.keys())
        .filter_map(|k| k.split_once('/').map(|(p, _)| p.to_owned()))
        .collect();
    set.into_iter().collect()
}

fn meta(name: &str, namespace: &str) -> Value {
    json!({"name": name, "namespace": namespace})
}

/// `<scheme>://<address>` for BMO; an address with a scheme is kept.
pub fn bmc_address(bmc: &Bmc) -> String {
    if bmc.address.contains("://") {
        return bmc.address.clone();
    }
    // The Bare Metal Operator's address schemes match the kit's names.
    let scheme = bmc.protocol.scheme();
    format!("{scheme}://{}", bmc.address)
}

/// `OpenStack` `network_data.json` for `node`: its address on the interface
/// with its MAC, a default route and DNS servers.
pub fn network_data(node: &Node, metal3: &Metal3) -> Value {
    let net = &metal3.node_network;
    let gateway = net
        .gateway
        .or(metal3.provisioning.gateway)
        .unwrap_or(metal3.provisioning.address);
    let mac = node.mac.clone().unwrap_or_default();
    let (kind, netmask, any) = match node.address {
        IpAddr::V4(_) => ("ipv4", v4_mask(metal3.provisioning.prefix()), "0.0.0.0"),
        IpAddr::V6(_) => ("ipv6", v6_mask(metal3.provisioning.prefix()), "::"),
    };
    json!({
        "links": [{"id": "nic0", "type": "phy", "ethernet_mac_address": mac}],
        "networks": [{
            "id": "net0", "type": kind, "link": "nic0",
            "ip_address": node.address.to_string(),
            "netmask": netmask,
            "routes": [{"network": any, "netmask": any, "gateway": gateway.to_string()}],
        }],
        "services": net.dns.iter().map(|d| json!({"type": "dns", "address": d.to_string()})).collect::<Vec<_>>(),
    })
}

fn v4_mask(prefix: u8) -> String {
    let bits = u32::MAX
        .checked_shl(32 - u32::from(prefix.min(32)))
        .unwrap_or(0);
    std::net::Ipv4Addr::from(bits).to_string()
}

fn v6_mask(prefix: u8) -> String {
    let bits = u128::MAX
        .checked_shl(128 - u32::from(prefix.min(128)))
        .unwrap_or(0);
    std::net::Ipv6Addr::from(bits).to_string()
}

fn bmc_secret(name: &str) -> String {
    format!("{name}-bmc")
}

fn network_secret(name: &str) -> String {
    format!("{name}-network")
}

/// Object names of one node's host: the `BareMetalHost` and its Secrets.
pub fn host_object_names(node: &str) -> [(&'static str, &'static str, String); 3] {
    [
        ("metal3.io/v1alpha1", "BareMetalHost", node.to_owned()),
        ("v1", "Secret", bmc_secret(node)),
        ("v1", "Secret", network_secret(node)),
    ]
}

/// The `BareMetalHost` of `node` with its BMC credentials (`password`,
/// resolved by the caller) and network data Secrets.
pub fn host(
    cluster: &str,
    namespace: &str,
    node: &Node,
    metal3: &Metal3,
    password: &SecretString,
) -> Vec<Value> {
    let bmc = node
        .bmc
        .as_ref()
        .expect("validated: Metal3 nodes have a BMC");
    let boot_mode = match metal3.boot_mode {
        BootMode::Uefi => "UEFI",
        BootMode::UefiSecureBoot => "UEFISecureBoot",
        BootMode::Legacy => "legacy",
    };
    let n = &node.name;
    let mut spec = json!({
        "online": true,
        // kiti's Ironic runs without automated cleaning.
        "automatedCleaningMode": "disabled",
        "bootMACAddress": node.mac.as_deref().unwrap_or_default(),
        "bootMode": boot_mode,
        "bmc": {
            "address": bmc_address(bmc),
            "credentialsName": bmc_secret(n),
        },
        "networkData": {"name": network_secret(n), "namespace": namespace},
    });
    // Only when set: the operator's own writes drop a `false` (Go
    // `omitempty`), and applying it again would change the host on every
    // build after the first.
    if bmc.insecure {
        spec["bmc"]["disableCertificateVerification"] = json!(true);
    }
    if let Some(dev) = &metal3.root_device {
        spec["rootDeviceHints"] = json!({"deviceName": dev});
    }
    vec![
        json!({
            "apiVersion": "v1", "kind": "Secret",
            "metadata": meta(&bmc_secret(n), namespace),
            "type": "Opaque",
            "stringData": {"username": bmc.username, "password": password.expose_secret()},
        }),
        json!({
            "apiVersion": "v1", "kind": "Secret",
            "metadata": meta(&network_secret(n), namespace),
            "type": "Opaque",
            "stringData": {"networkData": network_data(node, metal3).to_string()},
        }),
        json!({
            "apiVersion": "metal3.io/v1alpha1", "kind": "BareMetalHost",
            "metadata": {
                "name": n, "namespace": namespace,
                "labels": host_labels(cluster, node),
                // The kit describes the host; inspection would cost a deploy
                // ramdisk boot.
                "annotations": {"inspect.metal3.io": "disabled"},
            },
            "spec": spec,
        }),
    ]
}

/// The kit's labels of `node` plus the ones kiti selects hosts by (which
/// validation keeps the kit from setting).
fn host_labels(cluster: &str, node: &Node) -> Value {
    let mut labels: serde_json::Map<String, Value> = node
        .labels
        .iter()
        .map(|(k, v)| (k.clone(), json!(v)))
        .collect();
    labels.insert(CLUSTER_LABEL.into(), json!(cluster));
    labels.insert(ROLE_LABEL.into(), json!(role_value(role(node))));
    Value::Object(labels)
}

/// `sh` single-quoted string.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// The script nodes run before installing RKE2: fetch the artifacts from
/// the Day-0 HTTP server (TLS, kiti CA) and verify their sha256.
pub fn fetch_script(tarball: &Served, install_sh: &Served) -> String {
    let mut s = String::from(
        "#!/bin/sh\n# Generated by kiti: fetch the RKE2 install artifacts from the Day-0 host.\nset -eu\n",
    );
    let _ = writeln!(
        s,
        "fetch() {{\n  curl --fail --silent --show-error --location --retry 10 --retry-delay 5 \\\n    --retry-all-errors --cacert {ca} -o \"$2.part\" \"$1\"\n  echo \"$3  $2.part\" | sha256sum -c -\n  mv \"$2.part\" \"$2\"\n}}\nmkdir -p {ARTIFACTS}",
        ca = sh_quote(DAY0_CA),
    );
    for (served, dest) in [
        (tarball, format!("{ARTIFACTS}/rke2.linux-amd64.tar.gz")),
        (install_sh, "/opt/install.sh".to_owned()),
    ] {
        let _ = writeln!(
            s,
            "fetch {} {} {}",
            sh_quote(served.url.as_str()),
            sh_quote(&dest),
            sh_quote(&served.sha256)
        );
    }
    s
}

/// `sha256sum-amd64.txt` as `install.sh` expects it next to the tarball.
pub fn checksum_file(tarball: &Served) -> String {
    format!("{}  rke2.linux-amd64.tar.gz\n", tarball.sha256)
}

/// kube-vip as a static pod: holds `vip` (ARP) on the default-route
/// interface of the elected control-plane node. It uses RKE2's admin
/// kubeconfig (`type: File`: the pod waits until RKE2 has written it).
pub fn kube_vip_manifest(vip: IpAddr) -> String {
    let doc = json!({
        "apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": "kube-vip", "namespace": "kube-system"},
        "spec": {
            "hostNetwork": true,
            "hostAliases": [{"ip": "127.0.0.1", "hostnames": ["kubernetes"]}],
            "containers": [{
                "name": "kube-vip",
                "image": KUBE_VIP_IMAGE,
                "args": ["manager"],
                "env": [
                    {"name": "address", "value": vip.to_string()},
                    {"name": "port", "value": "6443"},
                    {"name": "vip_arp", "value": "true"},
                    {"name": "vip_cidr", "value": if vip.is_ipv4() { "32" } else { "128" }},
                    {"name": "cp_enable", "value": "true"},
                    {"name": "cp_namespace", "value": "kube-system"},
                    {"name": "vip_leaderelection", "value": "true"},
                    {"name": "vip_leasename", "value": "plndr-cp-lock"},
                    {"name": "vip_leaseduration", "value": "5"},
                    {"name": "vip_renewdeadline", "value": "3"},
                    {"name": "vip_retryperiod", "value": "1"},
                ],
                "securityContext": {"capabilities": {"add": ["NET_ADMIN", "NET_RAW"]}},
                "volumeMounts": [{"name": "kubeconfig", "mountPath": "/etc/kubernetes/admin.conf"}],
            }],
            "volumes": [{"name": "kubeconfig", "hostPath": {"path": "/etc/rancher/rke2/rke2.yaml", "type": "File"}}],
        },
    });
    serde_norway::to_string(&doc).expect("JSON values serialize")
}

fn registry_auth_secret(name: &str) -> String {
    format!("{name}-registry-auth")
}

fn registry_tls_secret(name: &str) -> String {
    format!("{name}-registry-tls")
}

/// RKE2 `privateRegistriesConfig`: every mirrored upstream through the
/// Day-0 registry at `<registry>/<upstream>/<repository>`, with its login
/// and CA from Secrets.
fn registries(w: &Workload<'_>) -> Value {
    let host = &w.registry.host;
    let endpoint = format!("https://{host}");
    let mirrors: serde_json::Map<String, Value> = w
        .registry
        .mirrored_upstreams()
        .into_iter()
        .map(|up| {
            let rewrite = format!("{}/$1", up.prefix);
            (
                up.host,
                json!({"endpoint": [endpoint], "rewrite": {"^(.*)$": rewrite}}),
            )
        })
        .collect();
    let mut config = json!({
        "authSecret": {"name": registry_auth_secret(w.name), "namespace": w.namespace},
    });
    if w.registry.ca_pem.is_some() {
        config["tls"] = json!({"tlsConfigSecret": {"name": registry_tls_secret(w.name), "namespace": w.namespace}});
    }
    json!({"mirrors": mirrors, "configs": {host.clone(): config}})
}

fn registry_secrets(w: &Workload<'_>) -> Vec<Value> {
    let c = &w.registry.credentials;
    let mut out = vec![json!({
        "apiVersion": "v1", "kind": "Secret",
        "metadata": meta(&registry_auth_secret(w.name), w.namespace),
        "type": "Opaque",
        "stringData": {"username": c.username, "password": c.password.expose_secret()},
    })];
    if let Some(d) = &w.proxy_dropin {
        out.push(json!({
            "apiVersion": "v1", "kind": "Secret",
            "metadata": meta(&proxy_secret(w.name), w.namespace),
            "type": "Opaque",
            "stringData": {"dropin": d.expose_secret()},
        }));
    }
    if let Some(ca) = &w.registry.ca_pem {
        out.push(json!({
            "apiVersion": "v1", "kind": "Secret",
            "metadata": meta(&registry_tls_secret(w.name), w.namespace),
            "type": "Opaque",
            "stringData": {"ca.crt": String::from_utf8_lossy(ca)},
        }));
    }
    out
}

/// Bootstrap settings shared by servers and agents.
fn bootstrap(w: &Workload<'_>, server: bool) -> (Value, Value, Value) {
    let checksums = checksum_file(&w.tarball);
    let file = |path: &str, perms: &str, content: String| json!({"path": path, "owner": "root:root", "permissions": perms, "content": content});
    let mut files = vec![
        file(DAY0_CA, "0644", w.http_ca_pem.to_owned()),
        file(
            FETCH_SCRIPT,
            "0700",
            fetch_script(&w.tarball, &w.install_sh),
        ),
        file(
            &format!("{ARTIFACTS}/sha256sum-amd64.txt"),
            "0644",
            checksums,
        ),
    ];
    if w.proxy_dropin.is_some() {
        let unit = if server { "rke2-server" } else { "rke2-agent" };
        files.push(json!({
            "path": format!("/etc/systemd/system/{unit}.service.d/http-proxy.conf"),
            "owner": "root:root", "permissions": "0600",
            "contentFrom": {"secret": {"name": proxy_secret(w.name), "key": "dropin"}},
        }));
    }
    if server {
        files.push(file(
            KUBE_VIP_MANIFEST,
            "0600",
            kube_vip_manifest(w.spec.control_plane_endpoint),
        ));
    }
    let mut agent = json!({
        "airGapped": true,
        "nodeLabels": [UUID_LABEL],
    });
    if !w.ntp.is_empty() {
        agent["ntp"] = json!({"enabled": true, "servers": w.ntp});
    }
    if !w.kubelet_args.is_empty() {
        agent["kubelet"] = json!({"extraArgs": w.kubelet_args});
    }
    if let Some(users) = login_user_data(if server {
        &w.cp_logins
    } else {
        &w.worker_logins
    }) {
        agent["additionalUserData"] = json!({"config": users});
    }
    (json!(files), agent, json!([format!("sh {FETCH_SCRIPT}")]))
}

fn cni(c: Rke2Cni) -> &'static str {
    match c {
        Rke2Cni::Canal => "canal",
        Rke2Cni::Calico => "calico",
        Rke2Cni::Cilium => "cilium",
        Rke2Cni::None => "none",
    }
}

fn machine_template(w: &Workload<'_>, name: &str, r: Role) -> Value {
    json!({
        "apiVersion": INFRA_VERSION, "kind": "Metal3MachineTemplate",
        "metadata": meta(name, w.namespace),
        "spec": {"template": {"spec": {
            "image": {
                "url": w.image.url.as_str(),
                "checksum": w.image.sha256,
                "checksumType": "sha256",
                // Served raw (see `kiti_ironic::Ironic::publish_raw`).
                "diskFormat": "raw",
            },
            "hostSelector": {"matchLabels": {CLUSTER_LABEL: w.name, ROLE_LABEL: role_value(r)}},
        }}},
    })
}

/// `RKE2ControlPlane` name (also the `Cluster`'s and `Metal3Cluster`'s).
pub fn control_plane_name(cluster: &str) -> String {
    cluster.to_owned()
}

/// `MachineDeployment` name of the workers.
pub fn workers_name(cluster: &str) -> String {
    format!("{cluster}-workers")
}

/// The cluster's objects (everything but the hosts).
pub fn cluster(w: &Workload<'_>) -> Vec<Value> {
    let name = w.name;
    let ns = w.namespace;
    let vip = w.spec.control_plane_endpoint.to_string();
    let cp_template = format!("{name}-control-plane");
    let workers = workers_name(name);
    let mut out = registry_secrets(w);
    out.push(json!({
        "apiVersion": CAPI_VERSION, "kind": "Cluster",
        "metadata": meta(name, ns),
        "spec": {
            "clusterNetwork": {
                "pods": {"cidrBlocks": [w.spec.network.pod_cidr]},
                "services": {"cidrBlocks": [w.spec.network.service_cidr]},
            },
            "controlPlaneRef": {"apiGroup": "controlplane.cluster.x-k8s.io", "kind": "RKE2ControlPlane", "name": control_plane_name(name)},
            "infrastructureRef": {"apiGroup": INFRA_GROUP, "kind": "Metal3Cluster", "name": name},
        },
    }));
    let mut m3c_meta = meta(name, ns);
    if !w.label_sync_prefixes.is_empty() {
        m3c_meta["annotations"] = json!({LABEL_SYNC_ANNOTATION: w.label_sync_prefixes.join(",")});
    }
    out.push(json!({
        "apiVersion": INFRA_VERSION, "kind": "Metal3Cluster",
        "metadata": m3c_meta,
        "spec": {
            "controlPlaneEndpoint": {"host": vip, "port": 6443},
            "cloudProviderEnabled": false,
        },
    }));
    out.push(machine_template(w, &cp_template, Role::ControlPlane));
    out.push(machine_template(w, &workers, Role::Worker));

    let (files, agent, pre) = bootstrap(w, true);
    out.push(json!({
        "apiVersion": CP_VERSION, "kind": "RKE2ControlPlane",
        "metadata": meta(&control_plane_name(name), ns),
        "spec": {
            "replicas": w.control_planes,
            "version": w.version,
            "registrationMethod": "control-plane-endpoint",
            // Bare metal has no spare host to surge into; below three
            // replicas the provider insists on a surge of one.
            "rolloutStrategy": {"type": "RollingUpdate", "rollingUpdate": {"maxSurge": u8::from(w.control_planes < 3)}},
            "machineTemplate": {"spec": {"infrastructureRef": {
                "apiGroup": INFRA_GROUP, "kind": "Metal3MachineTemplate", "name": cp_template,
            }}},
            "serverConfig": server_config(w, &vip),
            "agentConfig": agent,
            "privateRegistriesConfig": registries(w),
            "files": files,
            "preRKE2Commands": pre,
        },
    }));

    let (files, agent, pre) = bootstrap(w, false);
    out.push(json!({
        "apiVersion": BOOTSTRAP_VERSION, "kind": "RKE2ConfigTemplate",
        "metadata": meta(&workers, ns),
        "spec": {"template": {"spec": {
            "agentConfig": agent,
            "privateRegistriesConfig": registries(w),
            "files": files,
            "preRKE2Commands": pre,
        }}},
    }));
    let selector =
        json!({"cluster.x-k8s.io/cluster-name": name, "cluster.x-k8s.io/deployment-name": workers});
    out.push(json!({
        "apiVersion": CAPI_VERSION, "kind": "MachineDeployment",
        "metadata": meta(&workers, ns),
        "spec": {
            "clusterName": name,
            "replicas": w.workers,
            "selector": {"matchLabels": selector},
            // Delete before creating: no spare host.
            "rollout": {"strategy": {"type": "RollingUpdate", "rollingUpdate": {"maxSurge": 0, "maxUnavailable": 1}}},
            "template": {
                "metadata": {"labels": selector},
                "spec": {
                    "clusterName": name,
                    "version": w.version,
                    "bootstrap": {"configRef": {"apiGroup": "bootstrap.cluster.x-k8s.io", "kind": "RKE2ConfigTemplate", "name": workers}},
                    "infrastructureRef": {"apiGroup": INFRA_GROUP, "kind": "Metal3MachineTemplate", "name": workers},
                },
            },
        },
    }));
    out
}

/// Namespace of the cluster's objects in the management cluster.
pub fn namespace(name: &str) -> Value {
    json!({"apiVersion": "v1", "kind": "Namespace", "metadata": {"name": name}})
}

/// Counts per role among `nodes`.
pub fn replicas<'a>(nodes: impl IntoIterator<Item = &'a Node>) -> (usize, usize) {
    let mut counts = BTreeMap::<Role, usize>::new();
    for n in nodes {
        *counts.entry(role(n)).or_default() += 1;
    }
    (
        counts.get(&Role::ControlPlane).copied().unwrap_or(0),
        counts.get(&Role::Worker).copied().unwrap_or(0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiti_registry::Credentials;

    fn kit_spec() -> (CapiCluster, Vec<Node>) {
        let c: CapiCluster = serde_json::from_value(json!({
            "controlPlaneEndpoint": "192.168.62.200",
            "infrastructure": {
                "provider": "metal3",
                "image": {"url": "https://example.com/os.qcow2", "checksum": format!("sha256:{}", "a".repeat(64))},
                "provisioning": {"interface": "br0", "address": "192.168.62.1", "rangeStart": "192.168.62.100", "rangeEnd": "192.168.62.150"},
                "nodeNetwork": {"dns": ["192.168.62.1"]},
                "rootDevice": "/dev/vda",
            },
        }))
        .unwrap();
        let nodes: Vec<Node> = serde_json::from_value(json!([
            {"name": "cp-1", "address": "192.168.62.11", "mac": "52:54:00:00:00:01", "roles": ["control-plane", "etcd"],
             "bmc": {"address": "redfish+http://192.168.62.1:8000/redfish/v1/Systems/abc", "username": "admin", "password": {"env": "X"}}},
            {"name": "w-1", "address": "192.168.62.21", "mac": "52:54:00:00:00:02", "roles": ["worker"],
             "labels": {"example.com/zone": "a", "gpu": "true", "node-role.kubernetes.io/edge": ""},
             "bmc": {"address": "10.0.0.5", "protocol": "ipmi", "username": "admin", "password": {"env": "X"}, "insecure": true}},
        ]))
        .unwrap();
        (c, nodes)
    }

    fn served(url: &str, sha: char) -> Served {
        Served {
            url: url.parse().unwrap(),
            sha256: sha.to_string().repeat(64),
        }
    }

    fn access() -> RegistryAccess {
        RegistryAccess {
            host: "192.168.0.134:9302".into(),
            ca_pem: Some(b"REGCA".to_vec()),
            credentials: Credentials {
                username: "kiti".into(),
                password: "pw".to_owned().into(),
            },
            backend: kiti_api::v1alpha1::RegistryBackend::Zot,
            upstream: kiti_day0::Upstream::default(),
            mirrors: std::collections::BTreeSet::new(),
            mirrors_file: None,
        }
    }

    fn metal3(c: &CapiCluster) -> &Metal3 {
        let kiti_api::v1alpha1::CapiInfrastructure::Metal3(m) = &c.infrastructure;
        m
    }

    #[test]
    fn hosts_carry_bmc_network_and_role() {
        let (c, nodes) = kit_spec();
        let m = metal3(&c);
        let pw: SecretString = "s3cret".to_owned().into();
        let objs = host("edge", "edge", &nodes[0], m, &pw);
        assert_eq!(objs[0]["stringData"]["password"], "s3cret");
        let nd: Value =
            serde_json::from_str(objs[1]["stringData"]["networkData"].as_str().unwrap()).unwrap();
        assert_eq!(nd["links"][0]["ethernet_mac_address"], "52:54:00:00:00:01");
        assert_eq!(nd["networks"][0]["ip_address"], "192.168.62.11");
        assert_eq!(nd["networks"][0]["netmask"], "255.255.255.0");
        assert_eq!(nd["networks"][0]["routes"][0]["gateway"], "192.168.62.1");
        assert_eq!(nd["services"][0]["address"], "192.168.62.1");
        let bmh = &objs[2];
        assert_eq!(bmh["metadata"]["labels"][ROLE_LABEL], "control-plane");
        assert_eq!(bmh["spec"]["bootMACAddress"], "52:54:00:00:00:01");
        assert_eq!(bmh["spec"]["bootMode"], "UEFI");
        assert_eq!(bmh["spec"]["automatedCleaningMode"], "disabled");
        assert_eq!(bmh["spec"]["rootDeviceHints"]["deviceName"], "/dev/vda");
        assert_eq!(
            bmh["metadata"]["annotations"]["inspect.metal3.io"],
            "disabled"
        );
        assert_eq!(
            bmh["spec"]["bmc"]["address"],
            "redfish+http://192.168.62.1:8000/redfish/v1/Systems/abc"
        );
        assert!(
            bmh["spec"]["bmc"]
                .get("disableCertificateVerification")
                .is_none()
        );
        assert_eq!(bmh["spec"]["networkData"]["name"], "cp-1-network");
        let w = host("edge", "edge", &nodes[1], m, &pw);
        assert_eq!(w[2]["metadata"]["labels"][ROLE_LABEL], "worker");
        assert_eq!(w[2]["metadata"]["labels"]["example.com/zone"], "a");
        assert_eq!(w[2]["metadata"]["labels"]["gpu"], "true");
        assert_eq!(
            label_sync_prefixes(&nodes),
            ["example.com", "node-role.kubernetes.io"]
        );
        assert_eq!(w[2]["spec"]["bmc"]["address"], "ipmi://10.0.0.5");
        assert_eq!(w[2]["spec"]["bmc"]["disableCertificateVerification"], true);
        let names: Vec<_> = host_object_names("cp-1").into_iter().map(|n| n.2).collect();
        assert_eq!(names, ["cp-1", "cp-1-bmc", "cp-1-network"]);
    }

    #[test]
    fn masks() {
        assert_eq!(v4_mask(24), "255.255.255.0");
        assert_eq!(v4_mask(0), "0.0.0.0");
        assert_eq!(v4_mask(32), "255.255.255.255");
        assert_eq!(v6_mask(64), "ffff:ffff:ffff:ffff::");
    }

    #[test]
    fn fetch_script_quotes_and_verifies() {
        let s = fetch_script(
            &served("https://192.168.62.1:6180/rke2.linux-amd64.tar.gz", 'b'),
            &served("https://192.168.62.1:6180/it's.sh", 'c'),
        );
        assert!(s.starts_with("#!/bin/sh\n"));
        assert!(s.contains("--cacert '/etc/kiti/day0-ca.crt'"));
        assert!(s.contains(&format!(
            "fetch 'https://192.168.62.1:6180/rke2.linux-amd64.tar.gz' '/opt/rke2-artifacts/rke2.linux-amd64.tar.gz' '{}'",
            "b".repeat(64)
        )));
        assert!(s.contains(r"'https://192.168.62.1:6180/it'\''s.sh'"), "{s}");
        assert!(s.contains("sha256sum -c -"));
        assert!(!s.contains("{{"), "Jinja would expand it");
    }

    #[test]
    fn kube_vip_pins_image_and_vip() {
        let m = kube_vip_manifest("192.168.62.200".parse().unwrap());
        let v: Value = serde_norway::from_str(&m).unwrap();
        let c = &v["spec"]["containers"][0];
        assert_eq!(c["image"], KUBE_VIP_IMAGE);
        assert!(
            c["env"]
                .as_array()
                .unwrap()
                .contains(&json!({"name": "address", "value": "192.168.62.200"}))
        );
        assert!(!m.contains("{{"));
    }

    #[test]
    fn logins_group_users_and_keys_per_role() {
        let nodes: Vec<Node> = serde_json::from_value(json!([
            {"name": "a", "address": "10.0.0.1", "roles": ["control-plane", "etcd"], "ssh": {"user": "kiti", "key": {"env": "A"}}},
            {"name": "b", "address": "10.0.0.2", "roles": ["worker"], "ssh": {"user": "kiti", "key": {"env": "B"}}},
            {"name": "c", "address": "10.0.0.3", "roles": ["worker"], "ssh": {"user": "kiti", "key": {"env": "C"}}},
            {"name": "d", "address": "10.0.0.4", "roles": ["worker"], "ssh": {"user": "ops", "key": {"env": "B"}}},
            {"name": "e", "address": "10.0.0.5", "roles": ["worker"], "ssh": {"user": "kiti"}},
            {"name": "f", "address": "10.0.0.6", "roles": ["worker"]},
        ]))
        .unwrap();
        let key = |n: &Node| match n.name.as_str() {
            "a" => Some("ssh-ed25519 A".to_owned()),
            "b" | "d" => Some("ssh-ed25519 B".to_owned()),
            "c" => Some("ssh-ed25519 C".to_owned()),
            _ => None,
        };
        assert_eq!(
            logins(&nodes, Role::ControlPlane, key),
            [Login {
                user: "kiti".into(),
                keys: vec!["ssh-ed25519 A".into()]
            }]
        );
        assert_eq!(
            logins(&nodes, Role::Worker, key),
            [
                Login {
                    user: "kiti".into(),
                    keys: vec!["ssh-ed25519 B".into(), "ssh-ed25519 C".into()]
                },
                Login {
                    user: "ops".into(),
                    keys: vec!["ssh-ed25519 B".into()]
                },
            ]
        );
        assert!(login_user_data(&[]).is_none());
        let root = login_user_data(&[Login {
            user: "root".into(),
            keys: vec!["k".into()],
        }])
        .unwrap();
        assert!(root.contains("disable_root: false"), "{root}");
    }

    #[test]
    fn cluster_objects() {
        let (c, nodes) = kit_spec();
        let reg = access();
        let (cps, workers) = replicas(&nodes);
        assert_eq!((cps, workers), (1, 1));
        let w = Workload {
            name: "edge",
            namespace: "edge",
            spec: &c,
            metal3: metal3(&c),
            version: "v1.35.12+rke2r1",
            image: served("https://192.168.62.1:6180/os.qcow2", 'a'),
            tarball: served("https://192.168.62.1:6180/rke2.linux-amd64.tar.gz", 'b'),
            install_sh: served("https://192.168.62.1:6180/install.sh", 'c'),
            http_ca_pem: "HTTPCA",
            registry: &reg,
            ntp: &["pool.ntp.org".to_owned()],
            control_planes: cps,
            workers,
            kubelet_args: vec!["cpu-manager-policy=static".into()],
            disabled_charts: vec!["rke2-ingress-nginx"],
            label_sync_prefixes: vec!["example.com".into(), "a.io".into()],
            proxy_dropin: Some(
                "[Service]\nEnvironment=\"HTTPS_PROXY=http://u:p@proxy:3128\"\n"
                    .to_owned()
                    .into(),
            ),
            cp_logins: vec![Login {
                user: "kiti".into(),
                keys: vec!["ssh-ed25519 AAAACP".into()],
            }],
            worker_logins: Vec::new(),
        };
        let objs = cluster(&w);
        let cp_agent = &objs
            .iter()
            .find(|o| o["kind"] == "RKE2ControlPlane")
            .unwrap()["spec"]["agentConfig"];
        let users: serde_json::Value =
            serde_norway::from_str(cp_agent["additionalUserData"]["config"].as_str().unwrap())
                .unwrap();
        assert_eq!(users["users"][0]["name"], "kiti");
        assert_eq!(users["users"][0]["sudo"], "ALL=(ALL) NOPASSWD:ALL");
        assert_eq!(
            users["users"][0]["ssh_authorized_keys"],
            json!(["ssh-ed25519 AAAACP"])
        );
        assert!(users.get("disable_root").is_none());
        let wk = &objs
            .iter()
            .find(|o| o["kind"] == "RKE2ConfigTemplate")
            .unwrap()["spec"]["template"]["spec"]["agentConfig"];
        assert!(wk.get("additionalUserData").is_none(), "no worker login");
        let proxy = objs
            .iter()
            .find(|o| o["metadata"]["name"] == "edge-proxy")
            .unwrap();
        assert!(
            proxy["stringData"]["dropin"]
                .as_str()
                .unwrap()
                .contains("HTTPS_PROXY")
        );
        let text = serde_json::to_string(&objs).unwrap();
        assert!(text.contains("/etc/systemd/system/rke2-server.service.d/http-proxy.conf"));
        assert!(text.contains("/etc/systemd/system/rke2-agent.service.d/http-proxy.conf"));
        assert_eq!(
            text.matches("u:p@proxy").count(),
            1,
            "login only in the Secret"
        );
        assert_eq!(
            objs.iter().find(|o| o["kind"] == "Metal3Cluster").unwrap()["metadata"]["annotations"]
                [LABEL_SYNC_ANNOTATION],
            "example.com,a.io"
        );
        let by = |kind: &str| {
            objs.iter()
                .find(|o| o["kind"] == kind)
                .unwrap_or_else(|| panic!("{kind}"))
        };
        assert_eq!(by("Secret")["stringData"]["password"], "pw");
        let cl = by("Cluster");
        assert_eq!(cl["apiVersion"], CAPI_VERSION);
        assert_eq!(
            cl["spec"]["clusterNetwork"]["pods"]["cidrBlocks"][0],
            "10.42.0.0/16"
        );
        assert_eq!(cl["spec"]["controlPlaneRef"]["kind"], "RKE2ControlPlane");
        assert_eq!(
            by("Metal3Cluster")["spec"]["controlPlaneEndpoint"]["host"],
            "192.168.62.200"
        );

        let cp = by("RKE2ControlPlane");
        assert_eq!(cp["spec"]["replicas"], 1);
        assert_eq!(
            cp["spec"]["rolloutStrategy"]["rollingUpdate"]["maxSurge"],
            1
        );
        assert_eq!(cp["spec"]["version"], "v1.35.12+rke2r1");
        assert_eq!(cp["spec"]["serverConfig"]["cni"], "canal");
        assert_eq!(
            cp["spec"]["serverConfig"]["disableComponents"]["pluginComponents"],
            json!(["rke2-ingress-nginx"])
        );
        assert_eq!(
            cp["spec"]["serverConfig"]["disableComponents"]["kubernetesComponents"],
            json!(["cloudController"])
        );
        let agent = &cp["spec"]["agentConfig"];
        assert_eq!(agent["airGapped"], true);
        // Its check uses `[[`, which the nodes' `/bin/sh` may lack; the
        // fetch script and `install.sh` verify the tarball instead.
        assert!(agent.get("airGappedChecksum").is_none());
        assert_eq!(agent["nodeLabels"][0], UUID_LABEL);
        assert_eq!(
            agent["kubelet"]["extraArgs"][0],
            "cpu-manager-policy=static"
        );
        assert_eq!(agent["ntp"]["servers"][0], "pool.ntp.org");
        let regs = &cp["spec"]["privateRegistriesConfig"];
        assert_eq!(
            regs["mirrors"]["docker.io"]["endpoint"][0],
            "https://192.168.0.134:9302"
        );
        assert_eq!(
            regs["mirrors"]["quay.io"]["rewrite"]["^(.*)$"],
            "quay.io/$1"
        );
        let cfg = &regs["configs"]["192.168.0.134:9302"];
        assert_eq!(cfg["authSecret"]["name"], "edge-registry-auth");
        assert_eq!(cfg["tls"]["tlsConfigSecret"]["name"], "edge-registry-tls");
        let paths: Vec<_> = cp["spec"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["path"].as_str().unwrap())
            .collect();
        assert!(paths.contains(&KUBE_VIP_MANIFEST));
        assert!(paths.contains(&DAY0_CA));
        assert_eq!(
            cp["spec"]["preRKE2Commands"][0],
            "sh /opt/kiti/fetch-rke2.sh"
        );

        let tpl: Vec<_> = objs
            .iter()
            .filter(|o| o["kind"] == "Metal3MachineTemplate")
            .collect();
        assert_eq!(tpl.len(), 2);
        let spec = &tpl[0]["spec"]["template"]["spec"];
        assert_eq!(spec["image"]["checksum"], "a".repeat(64));
        assert_eq!(spec["image"]["diskFormat"], "raw");
        assert_eq!(
            spec["hostSelector"]["matchLabels"][ROLE_LABEL],
            "control-plane"
        );
        assert_eq!(
            tpl[1]["spec"]["template"]["spec"]["hostSelector"]["matchLabels"][ROLE_LABEL],
            "worker"
        );

        let ct = by("RKE2ConfigTemplate");
        let wfiles = ct["spec"]["template"]["spec"]["files"].as_array().unwrap();
        assert!(wfiles.iter().all(|f| f["path"] != KUBE_VIP_MANIFEST));
        let md = by("MachineDeployment");
        assert_eq!(md["spec"]["replicas"], 1);
        assert_eq!(
            md["spec"]["template"]["spec"]["bootstrap"]["configRef"]["name"],
            "edge-workers"
        );
        assert_eq!(
            md["spec"]["selector"]["matchLabels"],
            md["spec"]["template"]["metadata"]["labels"]
        );
        // Every object parses as a Kubernetes object.
        let text = serde_json::to_string(&objs).unwrap();
        assert_eq!(
            kiti_kube::parse_manifests(&text, "t").unwrap().len(),
            objs.len()
        );
    }
}

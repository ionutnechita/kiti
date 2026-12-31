// SPDX-License-Identifier: Apache-2.0
//! Semantic validation: rules that a type system cannot express.
//!
//! Every finding has a stable `code` (for docs and suppression later), a
//! field `path` and a message. Validation never stops at the first
//! problem: users get the full list in one run.

use std::collections::HashSet;
use std::fmt;
use std::net::IpAddr;
use std::path::Path;

use kiti_api::SecretRef;
use kiti_api::v1alpha1::{
    API_VERSION, CapiCluster, CapiInfrastructure, Cluster, ClusterNetwork, CpuManagerPolicy,
    KindCluster, Kit, Node, Os, RegistryBackend, Role,
};
use serde::Serialize;

/// Where KIND nodes read kiti's registry configuration (kept in sync with
/// `kiti_day0::CERTS_D`).
const KIND_CERTS_D: &str = "/etc/containerd/certs.d";

/// cloud-config keys kiti sets for PXE nodes (kept in sync with
/// `kiti_os::RESERVED_USER_DATA`).
const RESERVED_USER_DATA: &[&str] = &[
    "hostname",
    "fqdn",
    "preserve_hostname",
    "prefer_fqdn_over_hostname",
    "users",
    "user",
    "groups",
    "disable_root",
    "ssh_pwauth",
    "ssh_deletekeys",
    "ssh_keys",
    "ssh_genkeytypes",
    "ssh_authorized_keys",
    "ssh",
    "chpasswd",
    "password",
    "ntp",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub severity: Severity,
    pub code: &'static str,
    pub path: String,
    pub message: String,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sev = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(f, "{sev}[{}] {}: {}", self.code, self.path, self.message)
    }
}

/// Validate a kit, returning all findings (errors first).
pub fn validate(kit: &Kit) -> Vec<Finding> {
    let mut v = Validator::default();
    v.kit(kit);
    v.out.sort_by_key(|f| std::cmp::Reverse(f.severity));
    v.out
}

#[derive(Default)]
struct Validator {
    out: Vec<Finding>,
}

impl Validator {
    fn error(&mut self, code: &'static str, path: impl Into<String>, msg: impl Into<String>) {
        self.push(Severity::Error, code, path.into(), msg.into());
    }

    fn warn(&mut self, code: &'static str, path: impl Into<String>, msg: impl Into<String>) {
        self.push(Severity::Warning, code, path.into(), msg.into());
    }

    fn push(&mut self, severity: Severity, code: &'static str, path: String, message: String) {
        self.out.push(Finding {
            severity,
            code,
            path,
            message,
        });
    }

    fn kit(&mut self, kit: &Kit) {
        if kit.api_version != API_VERSION {
            self.error(
                "api-version",
                "apiVersion",
                format!("must be `{API_VERSION}`"),
            );
        }
        if !is_dns_label(&kit.metadata.name) {
            self.error(
                "name",
                "metadata.name",
                "must be a DNS-1123 label (a-z, 0-9, '-')",
            );
        }
        self.registry(kit);
        self.nodes(kit);
        self.cluster(kit);
        if let Some(os) = &kit.spec.os {
            self.os(kit, os);
        }
        self.services(kit);
        self.extensions(kit);
        self.host(kit);
        self.node_access(kit);
        self.outbound(kit);
        self.ironic_network(kit);
        self.day0_options(kit);
    }

    /// `spec.host.pki.algorithm` and `spec.registry.trivy*`.
    fn day0_options(&mut self, kit: &Kit) {
        if kit.spec.registry.trivy && kit.spec.registry.backend != RegistryBackend::Harbor {
            self.warn(
                "registry.trivy",
                "spec.registry.trivy",
                "ignored: only the `harbor` backend scans images",
            );
        }
        for (field, value) in [
            ("spec.registry.trivyDb", &kit.spec.registry.trivy_db),
            (
                "spec.registry.trivyJavaDb",
                &kit.spec.registry.trivy_java_db,
            ),
        ] {
            let Some(v) = value else { continue };
            if !v.rsplit_once('@').is_some_and(|(_, d)| is_sha256_digest(d)) {
                self.error(
                    "registry.trivy-db",
                    field,
                    "must be pinned by digest (`ghcr.io/aquasecurity/trivy-db:2@sha256:<64 hex>`)",
                );
            }
        }
        let pki = &kit.spec.host.pki;
        if pki.algorithm.is_some() && pki.ca.is_some() {
            self.warn(
                "pki.algorithm",
                "spec.host.pki.algorithm",
                "ignored for the kit's own CA: certificates follow its key (or P-384 for RSA)",
            );
        }
    }

    fn registry(&mut self, kit: &Kit) {
        let r = &kit.spec.registry;
        match (r.backend, &r.url) {
            (RegistryBackend::External, None) => {
                self.error(
                    "registry.url",
                    "spec.registry.url",
                    "required for backend `external`",
                );
            }
            (RegistryBackend::Zot | RegistryBackend::Harbor, Some(_)) => self.error(
                "registry.url",
                "spec.registry.url",
                "only allowed for backend `external`; local registries listen on `port`",
            ),
            _ => {}
        }
        if r.port == 0 {
            self.error("port", "spec.registry.port", "must not be 0");
        }
        if r.ca_file.is_some() && r.backend != RegistryBackend::External {
            self.warn(
                "registry.ca",
                "spec.registry.caFile",
                "ignored: kiti issues the CA for local registries",
            );
        }
        if r.backend == RegistryBackend::Harbor && r.username != "admin" {
            self.error(
                "registry.harbor-user",
                "spec.registry.username",
                "Harbor's administrator is always `admin`",
            );
        }
        self.secret("spec.registry.password", r.password.as_ref());
    }

    fn nodes(&mut self, kit: &Kit) {
        let mut names = HashSet::new();
        let mut addrs = HashSet::new();
        for (i, n) in kit.spec.nodes.iter().enumerate() {
            let p = format!("spec.nodes[{i}]");
            if !is_dns_label(&n.name) {
                self.error("node.name", format!("{p}.name"), "must be a DNS-1123 label");
            }
            if !names.insert(n.name.as_str()) {
                self.error(
                    "node.duplicate-name",
                    format!("{p}.name"),
                    format!("`{}` used twice", n.name),
                );
            }
            if !addrs.insert(n.address) {
                self.error(
                    "node.duplicate-address",
                    format!("{p}.address"),
                    format!("{} used twice", n.address),
                );
            }
            if n.roles.is_empty() {
                self.error(
                    "node.roles",
                    format!("{p}.roles"),
                    "at least one role is required",
                );
            }
            if let Some(mac) = &n.mac
                && !is_mac(mac)
            {
                self.error(
                    "node.mac",
                    format!("{p}.mac"),
                    "expected `aa:bb:cc:dd:ee:ff`",
                );
            }
            if let Some(ssh) = &n.ssh {
                if ssh.port == 0 {
                    self.error("port", format!("{p}.ssh.port"), "must not be 0");
                }
                self.secret(&format!("{p}.ssh.key"), ssh.key.as_ref());
                self.secret(&format!("{p}.ssh.password"), ssh.password.as_ref());
            }
            if let Some(bmc) = &n.bmc {
                self.secret(&format!("{p}.bmc.password"), Some(&bmc.password));
                if bmc.insecure {
                    self.warn(
                        "bmc.insecure",
                        format!("{p}.bmc.insecure"),
                        "BMC TLS verification disabled",
                    );
                }
            }
        }
    }

    fn cluster(&mut self, kit: &Kit) {
        let c = &kit.spec.cluster;
        let nodes = &kit.spec.nodes;
        if let Some(v) = c.version()
            && !is_kube_version(v)
        {
            self.error(
                "cluster.version",
                "spec.cluster.version",
                "expected `vMAJOR.MINOR.PATCH[+suffix]`",
            );
        }
        if !c.uses_nodes() && !matches!(c, Cluster::Plugin(_)) && !nodes.is_empty() {
            self.warn(
                "nodes.ignored",
                "spec.nodes",
                format!("ignored by provider `{}`", c.provider_name()),
            );
        }
        let cps = nodes
            .iter()
            .filter(|n| n.has_role(Role::ControlPlane))
            .count();
        if c.uses_nodes() && cps == 0 {
            self.error(
                "cluster.control-plane",
                "spec.nodes",
                "at least one node needs role `control-plane`",
            );
        }
        match c {
            Cluster::Kind(k) => {
                self.network("spec.cluster.network", &k.network);
                if k.control_planes == 0 {
                    self.error(
                        "kind.control-planes",
                        "spec.cluster.controlPlanes",
                        "must be at least 1",
                    );
                }
                for (i, m) in k.port_mappings.iter().enumerate() {
                    if m.host_port == 0 || m.container_port == 0 {
                        self.error(
                            "port",
                            format!("spec.cluster.portMappings[{i}]"),
                            "ports must not be 0",
                        );
                    }
                }
                self.kind_passthrough(k);
            }
            Cluster::Rke2(r) => {
                self.network("spec.cluster.network", &r.network);
                self.ssh_required(nodes);
                self.quorum(cps);
                self.secret("spec.cluster.token", r.token.as_ref());
                if let Some(v) = &r.version
                    && is_kube_version(v)
                    && !v.split_once("+rke2r").is_some_and(|(_, n)| {
                        !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit())
                    })
                {
                    self.error(
                        "rke2.version",
                        "spec.cluster.version",
                        "expected an RKE2 release such as `v1.35.12+rke2r1`",
                    );
                }
                // RKE2 servers always run etcd and the control plane together.
                for (i, n) in nodes.iter().enumerate() {
                    if n.has_role(Role::ControlPlane) != n.has_role(Role::Etcd) {
                        self.error(
                            "rke2.roles",
                            format!("spec.nodes[{i}].roles"),
                            "RKE2 servers need both `control-plane` and `etcd`",
                        );
                    }
                }
                // Set by kiti on every node (kept in sync with kiti-rke2).
                let reserved = [
                    "token",
                    "server",
                    "node-name",
                    "node-ip",
                    "cni",
                    "cluster-cidr",
                    "service-cidr",
                ];
                for k in r.config.keys().filter(|k| reserved.contains(&k.as_str())) {
                    self.error(
                        "rke2.config-reserved",
                        format!("spec.cluster.config.{k}"),
                        "set by kiti; use the matching kit field (`token`, `cni`, `network`, `spec.nodes`)",
                    );
                }
            }
            Cluster::Kubeadm(k) => {
                self.network("spec.cluster.network", &k.network);
                self.ssh_required(nodes);
                self.quorum(cps);
                if cps > 1 && k.control_plane_endpoint.is_none() {
                    self.error(
                        "kubeadm.endpoint",
                        "spec.cluster.controlPlaneEndpoint",
                        "required with more than one control-plane node",
                    );
                }
                self.secret("spec.cluster.token", k.token.as_ref());
                if let Some(SecretRef::Value(t)) = &k.token
                    && !is_bootstrap_token(t)
                {
                    self.error(
                        "kubeadm.token",
                        "spec.cluster.token",
                        "expected `[a-z0-9]{6}.[a-z0-9]{16}`",
                    );
                }
                for (i, n) in nodes.iter().enumerate() {
                    if n.has_role(Role::Etcd) && !n.has_role(Role::ControlPlane) {
                        self.error(
                            "kubeadm.etcd",
                            format!("spec.nodes[{i}].roles"),
                            "kubeadm runs etcd on control-plane nodes only",
                        );
                    }
                }
                for (field, map, reserved) in [
                    (
                        "kubelet",
                        &k.kubelet,
                        &["apiVersion", "kind", "cgroupDriver"][..],
                    ),
                    ("kubeProxy", &k.kube_proxy, &["apiVersion", "kind"][..]),
                ] {
                    for key in reserved.iter().filter(|r| map.contains_key(**r)) {
                        self.error(
                            "kubeadm.reserved",
                            format!("spec.cluster.{field}.{key}"),
                            "set by kiti",
                        );
                    }
                }
                for (i, p) in k.ignore_preflight_errors.iter().enumerate() {
                    if p.is_empty() || p.contains(',') {
                        self.error(
                            "kubeadm.preflight",
                            format!("spec.cluster.ignorePreflightErrors[{i}]"),
                            "one check name per entry",
                        );
                    }
                }
            }
            Cluster::Capi(capi) => self.capi(kit, capi),
            Cluster::Existing(e) => self.secret("spec.cluster.kubeconfig", Some(&e.kubeconfig)),
            Cluster::Plugin(p) => {
                if p.sha256.len() != 64 || !p.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                    self.error(
                        "plugin.sha256",
                        "spec.cluster.sha256",
                        "expected 64 hex digits (`sha256sum FILE`)",
                    );
                }
                let ns = p.namespace.as_bytes();
                if ns.is_empty()
                    || !ns.iter().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_'
                    })
                {
                    self.error(
                        "plugin.namespace",
                        "spec.cluster.namespace",
                        "lowercase letters, digits, `-` and `_`",
                    );
                }
            }
        }
    }

    /// Cluster API + Metal3 (RKE2 bootstrap): hosts are provisioned from
    /// their BMC; nodes get `address` statically on their `mac` interface.
    fn capi(&mut self, kit: &Kit, capi: &CapiCluster) {
        let nodes = &kit.spec.nodes;
        let cps = nodes
            .iter()
            .filter(|n| n.has_role(Role::ControlPlane))
            .count();
        self.network("spec.cluster.network", &capi.network);
        if cps > 0 && cps.is_multiple_of(2) {
            self.error(
                "capi.control-planes",
                "spec.nodes",
                format!(
                    "{cps} control-plane nodes: the RKE2 control-plane provider needs an odd number"
                ),
            );
        }
        if let Some(v) = &capi.version
            && is_kube_version(v)
            && !v
                .split_once("+rke2r")
                .is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
        {
            self.error(
                "capi.version",
                "spec.cluster.version",
                "expected an RKE2 release such as `v1.35.12+rke2r1`",
            );
        }
        if kit.spec.os.is_some() {
            self.error(
                "capi.os",
                "spec.os",
                "Metal3 provisions the OS itself; remove `spec.os`",
            );
        }
        if let Some(m) = &capi.management {
            self.secret("spec.cluster.management.kubeconfig", Some(&m.kubeconfig));
        }
        let vip = capi.control_plane_endpoint;
        if nodes.iter().any(|n| n.address == vip) {
            self.error(
                "capi.endpoint",
                "spec.cluster.controlPlaneEndpoint",
                "must be a free virtual IP, not a node address",
            );
        }
        let CapiInfrastructure::Metal3(m3) = &capi.infrastructure;
        if !is_sha256_digest(&m3.image.checksum) {
            self.error(
                "image.checksum",
                "spec.cluster.infrastructure.image.checksum",
                "expected `sha256:<64 hex>`",
            );
        }
        let p = &m3.provisioning;
        self.range(
            "spec.cluster.infrastructure.provisioning",
            p.range_start,
            p.range_end,
        );
        let in_range = |a: IpAddr| p.range_start <= a && a <= p.range_end;
        if in_range(vip) {
            self.error(
                "metal3.address-range",
                "spec.cluster.controlPlaneEndpoint",
                "inside the provisioning DHCP range",
            );
        }
        if !p.contains(vip) {
            self.error(
                "metal3.network",
                "spec.cluster.controlPlaneEndpoint",
                "outside the provisioning network",
            );
        }
        if let Some(dev) = &m3.root_device
            && dev.strip_prefix("/dev/").is_none_or(str::is_empty)
        {
            self.error(
                "metal3.root-device",
                "spec.cluster.infrastructure.rootDevice",
                "expected a device path such as `/dev/vda`",
            );
        }
        let mut macs = HashSet::new();
        for (i, n) in nodes.iter().enumerate() {
            let path = format!("spec.nodes[{i}]");
            if n.bmc.as_ref().is_none_or(|b| b.address.is_empty()) {
                self.error("metal3.bmc", format!("{path}.bmc"), "required by Metal3");
            }
            if n.bmc
                .as_ref()
                .is_some_and(|b| b.protocol == kiti_api::v1alpha1::BmcProtocol::Irmc)
            {
                self.error(
                    "metal3.bmc.protocol",
                    format!("{path}.bmc.protocol"),
                    "the bundled Ironic has no iRMC driver: use `redfish` (iRMC S5 and later speak Redfish)",
                );
            }
            match &n.mac {
                None => self.error("metal3.mac", format!("{path}.mac"), "required by Metal3"),
                Some(mac) if !macs.insert(mac.to_ascii_lowercase()) => self.error(
                    "metal3.duplicate-mac",
                    format!("{path}.mac"),
                    format!("{mac} used twice"),
                ),
                Some(_) => {}
            }
            if in_range(n.address) {
                self.error(
                    "metal3.address-range",
                    format!("{path}.address"),
                    "inside the provisioning DHCP range; node addresses are static",
                );
            }
            if !p.contains(n.address) {
                self.error(
                    "metal3.network",
                    format!("{path}.address"),
                    "outside the provisioning network: nodes get it on their provisioning NIC",
                );
            }
            // RKE2 servers always run etcd and the control plane together.
            if n.has_role(Role::ControlPlane) != n.has_role(Role::Etcd) {
                self.error(
                    "capi.roles",
                    format!("{path}.roles"),
                    "RKE2 servers need both `control-plane` and `etcd`",
                );
            }
            // The login user is created from `ssh.user` and the public
            // half of `ssh.key`; without both the node has no login.
            if n.ssh.as_ref().is_none_or(|s| s.key.is_none()) {
                self.warn(
                    "capi.login",
                    format!("{path}.ssh"),
                    "no `ssh.user` with `ssh.key`: the node gets no login user, so `kiti exec` and debugging cannot reach it",
                );
            }
        }
    }

    fn os(&mut self, kit: &Kit, os: &Os) {
        let Os::Pxe(pxe) = os;
        if !is_sha256_digest(&pxe.image.checksum) {
            self.error(
                "image.checksum",
                "spec.os.image.checksum",
                "expected `sha256:<64 hex>`",
            );
        }
        self.range(
            "spec.os.network",
            pxe.network.range_start,
            pxe.network.range_end,
        );
        let net = &pxe.network;
        let max = if net.address.is_ipv4() { 32 } else { 128 };
        if net.prefix() > max {
            self.error(
                "os.network.prefix",
                "spec.os.network.prefixLength",
                format!("must be at most {max}"),
            );
        }
        for (field, a) in [("rangeStart", net.range_start), ("rangeEnd", net.range_end)] {
            if !net.contains(a) {
                self.error(
                    "os.network.range",
                    format!("spec.os.network.{field}"),
                    "outside the provisioning network",
                );
            }
        }
        for (i, n) in kit.spec.nodes.iter().enumerate() {
            let p = format!("spec.nodes[{i}]");
            if n.mac.is_none() {
                self.error("os.mac", format!("{p}.mac"), "required for OS provisioning");
            }
            match &n.bmc {
                None => self.warn(
                    "os.bmc.manual",
                    format!("{p}.bmc"),
                    "no BMC: `kiti os provision` asks you to power the machine on (network boot) and off by hand",
                ),
                Some(b) => {
                    let scheme = b.address.split_once("://").map_or("", |(s, _)| s);
                    let ok = match b.protocol {
                        kiti_api::v1alpha1::BmcProtocol::Ipmi => scheme == "ipmi",
                        kiti_api::v1alpha1::BmcProtocol::Irmc => scheme == "irmc",
                        proto => {
                            let family = scheme.split_once('+').map_or(scheme, |(f, t)| {
                                if matches!(t, "http" | "https") { f } else { "" }
                            });
                            matches!(family, "redfish" | "http" | "https")
                                || family == proto.scheme()
                        }
                    };
                    if !ok {
                        self.error(
                            "os.bmc.address",
                            format!("{p}.bmc.address"),
                            "expected <protocol>[+http|+https]://host/redfish/v1/Systems/<id> (redfish, idrac-redfish, …), irmc://host or ipmi://host",
                        );
                    }
                    if b.protocol == kiti_api::v1alpha1::BmcProtocol::Irmc {
                        self.error(
                            "os.bmc.protocol",
                            format!("{p}.bmc.protocol"),
                            "the bundled Ironic has no iRMC driver: use `redfish` (iRMC S5 and later speak Redfish)",
                        );
                    }
                }
            }
            match &n.ssh {
                Some(ssh) => {
                    if ssh.key.is_none() {
                        self.error(
                            "os.ssh.key",
                            format!("{p}.ssh.key"),
                            "required: its public key is installed for `ssh.user`",
                        );
                    }
                    let mut c = ssh.user.bytes();
                    let valid = c
                        .next()
                        .is_some_and(|b| b.is_ascii_lowercase() || b == b'_')
                        && ssh.user.len() <= 32
                        && c.all(|b| {
                            b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'
                        });
                    if !valid {
                        self.error(
                            "os.ssh.user",
                            format!("{p}.ssh.user"),
                            "must be a lower-case login name ([a-z_][a-z0-9_-]*)",
                        );
                    }
                    if ssh.host_key.is_some() {
                        self.error(
                            "os.ssh.host-key",
                            format!("{p}.ssh.hostKey"),
                            "must be unset: kiti generates and pins the host key of provisioned nodes",
                        );
                    }
                }
                None => self.error("os.ssh", format!("{p}.ssh"), "required for OS provisioning"),
            }
            if !net.contains(n.address) {
                self.error(
                    "os.address",
                    format!("{p}.address"),
                    "must be on the provisioning network (it is configured on that NIC)",
                );
            } else if n.address >= net.range_start && n.address <= net.range_end {
                self.error(
                    "os.address.range",
                    format!("{p}.address"),
                    "inside the DHCP range of the provisioning network",
                );
            }
        }
    }

    /// `spec.os.nodeImages` and the Ironic ports of the provisioning
    /// network (OS provisioning or Metal3).
    fn ironic_network(&mut self, kit: &Kit) {
        let mut nets = Vec::new();
        if let Some(Os::Pxe(pxe)) = &kit.spec.os {
            nets.push(("spec.os.network", &pxe.network));
            for (name, image) in &pxe.node_images {
                let p = format!("spec.os.nodeImages.{name}");
                if !kit.spec.nodes.iter().any(|n| &n.name == name) {
                    self.error("os.node-images", p.clone(), "not a node of `spec.nodes`");
                }
                if !is_sha256_digest(&image.checksum) {
                    self.error(
                        "image.checksum",
                        format!("{p}.checksum"),
                        "expected `sha256:<64 hex>`",
                    );
                }
            }
        }
        if let Cluster::Capi(c) = &kit.spec.cluster {
            let CapiInfrastructure::Metal3(m3) = &c.infrastructure;
            nets.push(("spec.cluster.infrastructure.provisioning", &m3.provisioning));
        }
        for (path, net) in nets {
            let (api, http) = (net.api_port(), net.http_port());
            for (field, port) in [("ironicApiPort", api), ("ironicHttpPort", http)] {
                if port == 0 {
                    self.error("ironic.ports", format!("{path}.{field}"), "must not be 0");
                }
            }
            if api == http {
                self.error(
                    "ironic.ports",
                    format!("{path}.ironicHttpPort"),
                    "must differ from `ironicApiPort`",
                );
            }
            let registry_local = kit.spec.registry.backend != RegistryBackend::External;
            let same_host = kit.spec.host.address.is_none_or(|a| a == net.address);
            if registry_local && same_host && [api, http].contains(&kit.spec.registry.port) {
                self.warn(
                    "ironic.ports",
                    path,
                    "an Ironic port is the registry port: they collide when the registry listens on the provisioning address",
                );
            }
        }
    }

    fn services(&mut self, kit: &Kit) {
        let mut seen = HashSet::new();
        for (i, s) in kit.spec.services.selected.iter().enumerate() {
            if !seen.insert(s.name.as_str()) {
                self.error(
                    "service.duplicate",
                    format!("spec.services.selected[{i}].name"),
                    format!("`{}` selected twice", s.name),
                );
            }
            if let Some(v) = &s.values {
                self.value_secrets(&format!("spec.services.selected[{i}].values"), v);
            }
            self.service_tls(&format!("spec.services.selected[{i}].tls"), &s.tls);
        }
    }

    /// Per-service certificates (`tls`).
    fn service_tls(&mut self, path: &str, certs: &[kiti_api::v1alpha1::ServiceCertificate]) {
        let mut names = HashSet::new();
        for (j, c) in certs.iter().enumerate() {
            let p = format!("{path}[{j}]");
            if !is_dns_subdomain(&c.secret_name) {
                self.error(
                    "service.tls-name",
                    format!("{p}.secretName"),
                    "must be a DNS-1123 subdomain (a-z, 0-9, '-', '.')",
                );
            }
            if !names.insert(c.secret_name.as_str()) {
                self.error(
                    "service.tls-duplicate",
                    format!("{p}.secretName"),
                    format!("`{}` used twice", c.secret_name),
                );
            }
            if c.dns_names.is_empty() && c.ip_addresses.is_empty() {
                self.error(
                    "service.tls-san",
                    p.clone(),
                    "needs at least one of `dnsNames`, `ipAddresses`",
                );
            }
            for (k, n) in c.dns_names.iter().enumerate() {
                let host = n.strip_prefix("*.").unwrap_or(n);
                if !is_dns_subdomain(host) {
                    self.error(
                        "service.tls-dns",
                        format!("{p}.dnsNames[{k}]"),
                        format!("`{n}` is not a DNS name"),
                    );
                }
            }
            if c.duration
                .is_some_and(|d| d < std::time::Duration::from_hours(1))
            {
                self.error(
                    "service.tls-duration",
                    format!("{p}.duration"),
                    "cert-manager needs at least one hour",
                );
            }
        }
    }

    /// `{kitiSecret: <ref>}` placeholders in service values.
    fn value_secrets(&mut self, path: &str, v: &serde_json::Value) {
        use kiti_api::v1alpha1::{VALUE_SECRET_KEY, value_secret};
        match v {
            serde_json::Value::Object(m) => {
                if let Some(r) = value_secret(v) {
                    match r {
                        Ok(r) => self.secret(path, Some(&r)),
                        Err(e) => self.error("service.values-secret", path, e),
                    }
                    return;
                }
                if m.contains_key(VALUE_SECRET_KEY) {
                    self.error(
                        "service.values-secret",
                        path,
                        format!("`{VALUE_SECRET_KEY}` must be the only key of its map"),
                    );
                }
                for (k, x) in m {
                    self.value_secrets(&format!("{path}.{k}"), x);
                }
            }
            serde_json::Value::Array(a) => {
                for (i, x) in a.iter().enumerate() {
                    self.value_secrets(&format!("{path}[{i}]"), x);
                }
            }
            _ => {}
        }
    }

    fn extensions(&mut self, kit: &Kit) {
        /// Linux CPU list: `0-1,4,6-7`.
        fn is_cpu_list(s: &str) -> bool {
            let num =
                |n: &str| !n.is_empty() && n.len() <= 5 && n.bytes().all(|b| b.is_ascii_digit());
            s.split(',').all(|part| match part.split_once('-') {
                Some((a, b)) => num(a) && num(b) && a.parse::<u32>().ok() <= b.parse::<u32>().ok(),
                None => num(part),
            })
        }
        /// PCI vendor/device id: 4 hex digits.
        fn is_pci_id(s: &str) -> bool {
            s.len() == 4 && s.bytes().all(|b| b.is_ascii_hexdigit())
        }

        let ext = &kit.spec.extensions;
        if let Some(cm) = &ext.cpu_manager {
            let path = "spec.extensions.cpuManager.reservedCpus";
            // The static policy needs CPUs held back: a CPU list, or a CPU
            // quantity in `kubeReserved`/`systemReserved`.
            let cpu_reserved =
                cm.kube_reserved.contains_key("cpu") || cm.system_reserved.contains_key("cpu");
            match &cm.reserved_cpus {
                Some(c) if !is_cpu_list(c) => self.error(
                    "cpu-manager.cpus",
                    path,
                    format!("`{c}` is not a CPU list like `0-1,4`"),
                ),
                None if cm.policy == CpuManagerPolicy::Static && !cpu_reserved => self.error(
                    "cpu-manager.reserved",
                    path,
                    "the static policy needs CPUs reserved for system daemons",
                ),
                _ => {}
            }
            for (field, map) in [
                ("kubeReserved", &cm.kube_reserved),
                ("systemReserved", &cm.system_reserved),
            ] {
                for (k, v) in map {
                    if !matches!(k.as_str(), "cpu" | "memory" | "ephemeral-storage" | "pid") {
                        self.error(
                            "cpu-manager.reserved-resource",
                            format!("spec.extensions.cpuManager.{field}.{k}"),
                            "one of `cpu`, `memory`, `ephemeral-storage`, `pid`",
                        );
                    } else if v.trim().is_empty() || v.contains([',', '=']) {
                        self.error(
                            "cpu-manager.reserved-resource",
                            format!("spec.extensions.cpuManager.{field}.{k}"),
                            format!("`{v}` is not a quantity like `500m` or `1Gi`"),
                        );
                    }
                }
            }
            for (k, v) in &cm.policy_options {
                let p = format!("spec.extensions.cpuManager.policyOptions.{k}");
                if cm.policy != CpuManagerPolicy::Static {
                    self.error(
                        "cpu-manager.policy-options",
                        p.clone(),
                        "policy options need the static policy",
                    );
                }
                if v != "true" && v != "false" {
                    self.error(
                        "cpu-manager.policy-options",
                        p.clone(),
                        "must be \"true\" or \"false\"",
                    );
                }
                if !CPU_POLICY_OPTIONS.contains(&k.as_str()) {
                    self.warn(
                        "cpu-manager.policy-option",
                        p,
                        format!("not a known option ({})", CPU_POLICY_OPTIONS.join(", ")),
                    );
                }
            }
        }
        if let Some(gpu) = &ext.gpu {
            match &gpu.intel {
                None => self.warn(
                    "gpu.empty",
                    "spec.extensions.gpu",
                    "no GPU vendor set; nothing is installed",
                ),
                Some(i) if i.shared_dev_num == 0 => self.error(
                    "gpu.shared-dev-num",
                    "spec.extensions.gpu.intel.sharedDevNum",
                    "must be at least 1",
                ),
                Some(_) => {}
            }
        }
        let Some(sriov) = &ext.sriov else {
            return;
        };
        if sriov.policies.is_empty() {
            self.error(
                "sriov.policies",
                "spec.extensions.sriov.policies",
                "needs at least one policy",
            );
        }
        let mut resources = HashSet::new();
        let mut names = HashSet::new();
        for (i, p) in sriov.policies.iter().enumerate() {
            let path = format!("spec.extensions.sriov.policies[{i}]");
            if !is_dns_label(&p.name) {
                self.error(
                    "sriov.name",
                    format!("{path}.name"),
                    "must be a DNS-1123 label (a-z, 0-9, '-')",
                );
            }
            if !names.insert(p.name.as_str()) {
                self.error(
                    "sriov.duplicate",
                    format!("{path}.name"),
                    format!("policy `{}` defined twice", p.name),
                );
            }
            let r = &p.resource_name;
            if r.is_empty() || !r.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                self.error(
                    "sriov.resource-name",
                    format!("{path}.resourceName"),
                    "letters, digits and `_` only (advertised as `openshift.io/<name>`)",
                );
            }
            if p.num_vfs == 0 {
                self.error(
                    "sriov.num-vfs",
                    format!("{path}.numVfs"),
                    "must be at least 1",
                );
            }
            let sel = &p.nic_selector;
            if sel.vendor.is_none() && sel.device_id.is_none() && sel.pf_names.is_empty() {
                self.error(
                    "sriov.selector",
                    format!("{path}.nicSelector"),
                    "selects every NIC; set at least one field",
                );
            }
            for (field, id) in [("vendor", &sel.vendor), ("deviceId", &sel.device_id)] {
                if let Some(id) = id
                    && !is_pci_id(id)
                {
                    self.error(
                        "sriov.selector",
                        format!("{path}.nicSelector.{field}"),
                        format!("`{id}` is not a PCI id (4 hex digits, e.g. `8086`)"),
                    );
                }
            }
            if sel.pf_names.iter().any(|n| n.trim().is_empty()) {
                self.error(
                    "sriov.selector",
                    format!("{path}.nicSelector.pfNames"),
                    "interface names must not be empty",
                );
            }
            resources.insert(p.resource_name.as_str());
        }
        let mut networks = HashSet::new();
        for (i, n) in sriov.networks.iter().enumerate() {
            let path = format!("spec.extensions.sriov.networks[{i}]");
            for (field, v) in [("name", &n.name), ("namespace", &n.namespace)] {
                if !is_dns_label(v) {
                    self.error(
                        "sriov.name",
                        format!("{path}.{field}"),
                        "must be a DNS-1123 label (a-z, 0-9, '-')",
                    );
                }
            }
            if !networks.insert(n.name.as_str()) {
                self.error(
                    "sriov.duplicate",
                    format!("{path}.name"),
                    format!("network `{}` defined twice", n.name),
                );
            }
            if !resources.contains(n.resource_name.as_str()) {
                self.error(
                    "sriov.resource",
                    format!("{path}.resourceName"),
                    format!("no policy provides `{}`", n.resource_name),
                );
            }
            if n.vlan.is_some_and(|v| v > 4094) {
                self.error("sriov.vlan", format!("{path}.vlan"), "must be 0 to 4094");
            }
            if let Some(q) = n.vlan_qos {
                if q > 7 {
                    self.error("sriov.vlan", format!("{path}.vlanQos"), "must be 0 to 7");
                }
                if n.vlan.is_none_or(|v| v == 0) {
                    self.error(
                        "sriov.vlan",
                        format!("{path}.vlanQos"),
                        "needs a `vlan` (QoS rides in the VLAN tag)",
                    );
                }
            }
            if let Some(ipam) = &n.ipam {
                self.sriov_ipam(&format!("{path}.ipam"), ipam);
            }
        }
    }

    fn sriov_ipam(&mut self, path: &str, ipam: &kiti_api::v1alpha1::SriovIpam) {
        use kiti_api::v1alpha1::{IpamRoute, SriovIpam};
        let routes = |v: &mut Self, rs: &[IpamRoute]| {
            for (i, r) in rs.iter().enumerate() {
                if !is_cidr(&r.dst) {
                    v.error(
                        "sriov.ipam",
                        format!("{path}.routes[{i}].dst"),
                        format!("`{}` is not a CIDR", r.dst),
                    );
                }
            }
        };
        match ipam {
            SriovIpam::HostLocal(h) => {
                if !is_cidr(&h.subnet) {
                    self.error(
                        "sriov.ipam",
                        format!("{path}.subnet"),
                        format!("`{}` is not a CIDR", h.subnet),
                    );
                }
                if let (Some(a), Some(b)) = (h.range_start, h.range_end) {
                    self.range(path, a, b);
                }
                routes(self, &h.routes);
            }
            SriovIpam::Whereabouts(w) => {
                // `10.0.0.0/24` or `10.0.0.10-10.0.0.20/24`.
                let ok = match w.range.split_once('-') {
                    None => is_cidr(&w.range),
                    Some((start, rest)) => start.parse::<IpAddr>().is_ok() && is_cidr(rest),
                };
                if !ok {
                    self.error(
                        "sriov.ipam",
                        format!("{path}.range"),
                        format!("`{}` is not a CIDR or `start-end/prefix`", w.range),
                    );
                }
                for (i, e) in w.exclude.iter().enumerate() {
                    if !is_cidr(e) {
                        self.error(
                            "sriov.ipam",
                            format!("{path}.exclude[{i}]"),
                            format!("`{e}` is not a CIDR"),
                        );
                    }
                }
                routes(self, &w.routes);
            }
            SriovIpam::Raw(r) => {
                if !r
                    .config
                    .get("type")
                    .is_some_and(serde_json::Value::is_string)
                {
                    self.error(
                        "sriov.ipam",
                        format!("{path}.config.type"),
                        "a CNI IPAM configuration needs a `type`",
                    );
                }
            }
        }
    }

    /// SSH jump hosts, BMC drivers and CAs, node labels, PXE
    /// customisation, bring-your-own PKI.
    fn node_access(&mut self, kit: &Kit) {
        let nodes = &kit.spec.nodes;
        for (i, n) in nodes.iter().enumerate() {
            let p = format!("spec.nodes[{i}]");
            if let Some(j) = n.ssh.as_ref().and_then(|s| s.jump.as_ref()) {
                let jp = format!("{p}.ssh.jump");
                match (&j.node, &j.address) {
                    (Some(name), None) => {
                        match nodes.iter().find(|o| &o.name == name) {
                            None => self.error(
                                "ssh.jump",
                                format!("{jp}.node"),
                                format!("no node `{name}` in spec.nodes"),
                            ),
                            Some(o) if o.name == n.name => {
                                self.error("ssh.jump", format!("{jp}.node"), "a node cannot be its own jump host");
                            }
                            Some(o) if o.ssh.is_none() => self.error(
                                "ssh.jump",
                                format!("{jp}.node"),
                                format!("node `{name}` has no `ssh` settings"),
                            ),
                            Some(o) if o.ssh.as_ref().is_some_and(|s| s.jump.is_some()) => self.error(
                                "ssh.jump",
                                format!("{jp}.node"),
                                format!("node `{name}` is reached through a jump host itself; only one hop is supported"),
                            ),
                            Some(_) => {}
                        }
                        if j.user.is_some()
                            || j.key.is_some()
                            || j.password.is_some()
                            || j.host_key.is_some()
                        {
                            self.error(
                                "ssh.jump",
                                jp.clone(),
                                "with `node`, the jump host's own `ssh` settings are used: drop user, key, password and hostKey",
                            );
                        }
                    }
                    (None, Some(a)) => {
                        if a.trim().is_empty() {
                            self.error("ssh.jump", format!("{jp}.address"), "must not be empty");
                        }
                        if j.port == 0 {
                            self.error("port", format!("{jp}.port"), "must not be 0");
                        }
                        self.secret(&format!("{jp}.key"), j.key.as_ref());
                        self.secret(&format!("{jp}.password"), j.password.as_ref());
                        if j.host_key.is_none() {
                            self.warn(
                                "ssh.jump.host-key",
                                format!("{jp}.hostKey"),
                                "not pinned: the jump host must already be in ~/.ssh/known_hosts (it is never trusted on first use)",
                            );
                        }
                    }
                    _ => self.error("ssh.jump", jp, "set exactly one of `node` and `address`"),
                }
            }
            if let Some(b) = &n.bmc {
                if b.ca_file.is_some()
                    && !b.protocol.is_redfish()
                    && b.protocol != kiti_api::v1alpha1::BmcProtocol::Irmc
                {
                    self.warn(
                        "bmc.ca",
                        format!("{p}.bmc.caFile"),
                        "ignored: IPMI has no TLS",
                    );
                }
                if b.ca_file.is_some() && b.insecure {
                    self.error(
                        "bmc.ca",
                        format!("{p}.bmc.caFile"),
                        "conflicts with `insecure: true`",
                    );
                }
                if b.ca_file.is_some() && matches!(kit.spec.cluster, Cluster::Capi(_)) {
                    self.warn(
                        "bmc.ca",
                        format!("{p}.bmc.caFile"),
                        "used by `kiti doctor` only: the Bare Metal Operator has no per-host CA; Ironic verifies the BMC against its system CAs",
                    );
                }
            }
            for k in n.labels.keys() {
                if matches!(k.as_str(), "kiti.dev/cluster" | "kiti.dev/role") {
                    self.error("node.labels", format!("{p}.labels.{k}"), "set by kiti");
                }
            }
        }
        if let Some(Os::Pxe(pxe)) = &kit.spec.os {
            if let Some(dev) = &pxe.root_device
                && dev.strip_prefix("/dev/").is_none_or(str::is_empty)
            {
                self.error(
                    "os.root-device",
                    "spec.os.rootDevice",
                    "expected a device path such as `/dev/sda`",
                );
            }
            for (i, a) in pxe.kernel_args.iter().enumerate() {
                let plain = !a.is_empty()
                    && a.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.,:=/+-@".contains(&b));
                if !plain {
                    self.error(
                        "os.kernel-args",
                        format!("spec.os.kernelArgs[{i}]"),
                        "one argument per entry, from [A-Za-z0-9_.,:=/+-@] (no spaces or quotes)",
                    );
                }
            }
            for (i, pkg) in pxe.packages.iter().enumerate() {
                if pkg.trim().is_empty() || pkg.contains(char::is_whitespace) {
                    self.error(
                        "os.packages",
                        format!("spec.os.packages[{i}]"),
                        "one package name per entry",
                    );
                }
            }
            self.check_package_mirror(pxe);
            for k in pxe.user_data.keys() {
                if RESERVED_USER_DATA.contains(&k.as_str()) {
                    self.error(
                        "os.user-data",
                        format!("spec.os.userData.{k}"),
                        "set by kiti (login user, SSH keys, host name, `spec.host.ntp`)",
                    );
                }
            }
        }
        let pki = &kit.spec.host.pki;
        for (field, pair) in [
            ("ca", &pki.ca),
            ("registry", &pki.registry),
            ("issuer", &pki.issuer),
        ] {
            if let Some(pair) = pair {
                self.secret(&format!("spec.host.pki.{field}.key"), Some(&pair.key));
            }
        }
        if pki.registry.is_some() && kit.spec.registry.backend == RegistryBackend::External {
            self.warn(
                "pki.registry",
                "spec.host.pki.registry",
                "ignored: an external registry brings its own certificate",
            );
        }
        if pki.registry.is_some() && pki.ca.is_none() {
            self.error(
                "pki.registry",
                "spec.host.pki.registry",
                "requires `spec.host.pki.ca`: the certificate must chain to the workspace CA",
            );
        }
        self.pki_issuer(kit);
    }

    /// `spec.os.packageMirror`: a snapshot id, package names apt takes as
    /// such, and something to serve.
    fn check_package_mirror(&mut self, pxe: &kiti_api::v1alpha1::Pxe) {
        let Some(m) = &pxe.package_mirror else {
            return;
        };
        if !kiti_api::v1alpha1::valid_snapshot(m.snapshot()) {
            self.error(
                "os.package-mirror.snapshot",
                "spec.os.packageMirror.snapshot",
                "expected an archive snapshot as `YYYYMMDDTHHMMSSZ` (`20261213T000000Z`)",
            );
        }
        if pxe.packages.is_empty() {
            self.warn(
                "os.package-mirror.unused",
                "spec.os.packageMirror",
                "`spec.os.packages` is empty: nothing to serve",
            );
        }
        for (i, p) in pxe.packages.iter().enumerate() {
            if !kiti_api::v1alpha1::valid_package_spec(p) {
                self.error(
                    "os.package-mirror.package",
                    format!("spec.os.packages[{i}]"),
                    "with `packageMirror`, a Debian package name, optionally `=<version>`",
                );
            }
        }
        if pxe.user_data.contains_key("apt") {
            self.warn(
                "os.package-mirror.user-data",
                "spec.os.userData.apt",
                "merged over the apt sources kiti sets for `packageMirror`",
            );
        }
    }

    /// `spec.host.pki.issuer`; its certificate is checked against the CA
    /// by `kiti kit validate` (files) and at `kiti service deploy`.
    fn pki_issuer(&mut self, kit: &Kit) {
        let pki = &kit.spec.host.pki;
        if pki.issuer.is_none() {
            return;
        }
        if pki.ca.is_none() {
            self.error(
                "pki.issuer",
                "spec.host.pki.issuer",
                "requires `spec.host.pki.ca`: the intermediate must chain to the workspace CA",
            );
        }
        let cert_manager = kit
            .spec
            .services
            .selected
            .iter()
            .any(|s| s.enabled && s.name == "cert-manager");
        if !cert_manager {
            self.warn(
                "pki.issuer",
                "spec.host.pki.issuer",
                "ignored: only cert-manager's `kiti-ca` ClusterIssuer uses it",
            );
        }
    }

    fn host(&mut self, kit: &Kit) {
        if kit.spec.cluster.uses_nodes() && kit.spec.nodes.len() > 1 && kit.spec.host.ntp.is_empty()
        {
            self.warn(
                "host.ntp",
                "spec.host.ntp",
                "no NTP servers: clock drift between nodes breaks certificates and etcd",
            );
        }
        for (i, server) in kit.spec.host.ntp.iter().enumerate() {
            if !is_host(server) {
                self.error(
                    "host.ntp.server",
                    format!("spec.host.ntp[{i}]"),
                    "must be an IP address or a host name, without port or options",
                );
            }
        }
    }

    /// `spec.host.proxy` and `spec.registry.upstream`.
    fn outbound(&mut self, kit: &Kit) {
        if let Some(p) = &kit.spec.host.proxy {
            for (field, url) in [("http", &p.http), ("https", &p.https)] {
                let Some(u) = url else { continue };
                let path = format!("spec.host.proxy.{field}");
                if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
                    self.error(
                        "host.proxy.url",
                        &path,
                        "must be an `http://` or `https://` URL with a host",
                    );
                }
                if !u.username().is_empty() || u.password().is_some() {
                    self.error(
                        "host.proxy.url",
                        &path,
                        "must not contain a login; use `username` and `password` (a secret reference)",
                    );
                }
            }
            if p.password.is_some() && p.username.is_none() {
                self.error(
                    "host.proxy.login",
                    "spec.host.proxy.username",
                    "required with `password`",
                );
            }
            self.secret("spec.host.proxy.password", p.password.as_ref());
        }
        let mut hosts = HashSet::new();
        for (i, u) in kit.spec.registry.upstream.iter().enumerate() {
            let path = format!("spec.registry.upstream[{i}]");
            if u.host.is_empty() || u.host.contains(['/', ' ']) || u.host.contains("://") {
                self.error(
                    "registry.upstream.host",
                    format!("{path}.host"),
                    "must be a registry name as in image references (`docker.io`, `host:port`)",
                );
            }
            if !hosts.insert(u.host.to_ascii_lowercase()) {
                self.error(
                    "registry.upstream.duplicate",
                    format!("{path}.host"),
                    format!("`{}` listed twice", u.host),
                );
            }
            self.secret(&format!("{path}.password"), Some(&u.password));
        }
    }

    fn ssh_required(&mut self, nodes: &[Node]) {
        for (i, n) in nodes.iter().enumerate() {
            if n.ssh.is_none() {
                self.error(
                    "node.ssh",
                    format!("spec.nodes[{i}].ssh"),
                    "required: the provider installs over SSH",
                );
            }
        }
    }

    fn quorum(&mut self, control_planes: usize) {
        if control_planes > 1 && control_planes.is_multiple_of(2) {
            self.warn(
                "cluster.quorum",
                "spec.nodes",
                format!("{control_planes} control-plane nodes: an even count adds no etcd fault tolerance"),
            );
        }
    }

    /// KIND pass-through settings may add to kiti's configuration, never
    /// replace what makes the cluster work: the registry mount and
    /// containerd registry configuration, the `ingress-ready` label, the
    /// kubelet patch and the networks.
    fn kind_passthrough(&mut self, k: &KindCluster) {
        const LABEL: &str = "ingress-ready";
        if k.node_labels.contains_key(LABEL) {
            self.error(
                "kind.label",
                format!("spec.cluster.nodeLabels.{LABEL}"),
                "set by kiti on the first control-plane node",
            );
        }
        let certs_d = Path::new(KIND_CERTS_D);
        for (i, m) in k.extra_mounts.iter().enumerate() {
            let path = format!("spec.cluster.extraMounts[{i}]");
            for (field, p) in [
                ("hostPath", &m.host_path),
                ("containerPath", &m.container_path),
            ] {
                if !p.is_absolute() || p.components().any(|c| c == std::path::Component::ParentDir)
                {
                    self.error(
                        "kind.mount",
                        format!("{path}.{field}"),
                        "must be an absolute path without `..`",
                    );
                }
            }
            if m.container_path.starts_with(certs_d) || certs_d.starts_with(&m.container_path) {
                self.error(
                    "kind.mount",
                    format!("{path}.containerPath"),
                    format!("would cover kiti's registry configuration at `{KIND_CERTS_D}`"),
                );
            }
        }
        for (i, p) in k.kubeadm_config_patches.iter().enumerate() {
            let path = format!("spec.cluster.kubeadmConfigPatches[{i}]");
            let Ok(serde_json::Value::Object(doc)) = serde_norway::from_str(p) else {
                self.error("kind.patch", path, "must be a YAML mapping with `kind`");
                continue;
            };
            match doc.get("kind").and_then(|v| v.as_str()) {
                Some("KubeletConfiguration") => self.error(
                    "kind.patch",
                    path,
                    "use `spec.cluster.kubelet` for kubelet settings",
                ),
                Some("ClusterConfiguration") if doc.contains_key("networking") => self.error(
                    "kind.patch",
                    path,
                    "use `spec.cluster.network` for the pod and service networks",
                ),
                Some(_) => {}
                None => self.error("kind.patch", path, "must be a YAML mapping with `kind`"),
            }
        }
        for (i, p) in k.containerd_config_patches.iter().enumerate() {
            let registry = p.lines().map(str::trim).any(|l| {
                (l.starts_with('[') && l.contains("registry")) || l.starts_with("config_path")
            });
            if registry {
                self.error(
                    "kind.patch",
                    format!("spec.cluster.containerdConfigPatches[{i}]"),
                    "registries are configured by kiti: use `spec.registry`",
                );
            }
        }
    }

    fn network(&mut self, path: &str, n: &ClusterNetwork) {
        for (field, cidr) in [("podCidr", &n.pod_cidr), ("serviceCidr", &n.service_cidr)] {
            if !is_cidr(cidr) {
                self.error(
                    "cidr",
                    format!("{path}.{field}"),
                    format!("`{cidr}` is not a CIDR"),
                );
            }
        }
        if n.pod_cidr == n.service_cidr {
            self.error(
                "cidr.overlap",
                format!("{path}.serviceCidr"),
                "must differ from podCidr",
            );
        } else if cidrs_overlap(&n.pod_cidr, &n.service_cidr) {
            self.warn(
                "cidr.overlap",
                format!("{path}.serviceCidr"),
                "overlaps podCidr: a pod and a service can get the same address. Choose other \
                 networks for a new cluster; those of a running one cannot be changed",
            );
        }
    }

    fn range(&mut self, path: &str, start: IpAddr, end: IpAddr) {
        if start.is_ipv4() != end.is_ipv4() {
            self.error(
                "range.family",
                format!("{path}.rangeEnd"),
                "start and end differ in address family",
            );
        } else if start > end {
            self.error(
                "range.order",
                format!("{path}.rangeEnd"),
                "must not be below rangeStart",
            );
        }
    }

    fn secret(&mut self, path: &str, s: Option<&SecretRef>) {
        if s.is_some_and(SecretRef::is_inline) {
            self.warn(
                "secret.inline",
                path,
                "inline secret; prefer `env:` or `file:`",
            );
        }
    }
}

fn is_dns_label(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 63
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        && b[0] != b'-'
        && b[b.len() - 1] != b'-'
}

fn is_mac(s: &str) -> bool {
    let parts: Vec<_> = s.split(':').collect();
    parts.len() == 6
        && parts
            .iter()
            .all(|p| p.len() == 2 && p.bytes().all(|c| c.is_ascii_hexdigit()))
}

fn is_kube_version(s: &str) -> bool {
    let Some(rest) = s.strip_prefix('v') else {
        return false;
    };
    let core = rest.split(['+', '-']).next().unwrap_or_default();
    let parts: Vec<_> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()))
}

/// Static CPU manager policy options the kubelet knows.
const CPU_POLICY_OPTIONS: &[&str] = &[
    "full-pcpus-only",
    "distribute-cpus-across-numa",
    "align-by-socket",
    "distribute-cpus-across-cores",
    "strict-cpu-reservation",
    "prefer-align-cpus-by-uncorecache",
];

/// DNS-1123 subdomain: dot-separated labels, at most 253 characters.
fn is_dns_subdomain(s: &str) -> bool {
    s.len() <= 253 && s.split('.').all(is_dns_label)
}

/// An IP address or a DNS host name (any case, a final dot allowed). A
/// name whose last label is a number is a mistyped address.
fn is_host(s: &str) -> bool {
    // Resolvers accept `_` in a name, and some networks use it.
    let name = s.strip_suffix('.').unwrap_or(s).to_ascii_lowercase();
    let name = name.replace('_', "x");
    let numeric = |l: &str| l.bytes().all(|c| c.is_ascii_digit());
    s.parse::<IpAddr>().is_ok()
        || is_dns_subdomain(&name) && !name.rsplit('.').next().is_some_and(numeric)
}

fn is_cidr(s: &str) -> bool {
    let Some((ip, prefix)) = s.split_once('/') else {
        return false;
    };
    let (Ok(ip), Ok(prefix)) = (ip.parse::<IpAddr>(), prefix.parse::<u8>()) else {
        return false;
    };
    prefix <= if ip.is_ipv4() { 32 } else { 128 }
}

/// Whether two CIDRs share addresses: the same family and the same bits up
/// to the shorter prefix.
fn cidrs_overlap(a: &str, b: &str) -> bool {
    let parse = |s: &str| {
        let (ip, prefix) = s.split_once('/').filter(|_| is_cidr(s))?;
        let (bits, width) = match ip.parse().ok()? {
            IpAddr::V4(ip) => (u128::from(ip.to_bits()), 32),
            IpAddr::V6(ip) => (ip.to_bits(), 128),
        };
        Some((bits, width, prefix.parse::<u32>().ok()?))
    };
    let (Some((a, width, p)), Some((b, other, q))) = (parse(a), parse(b)) else {
        return false;
    };
    width == other && (a ^ b).checked_shr(width - p.min(q)).unwrap_or(0) == 0
}

/// kubeadm bootstrap token: `[a-z0-9]{6}.[a-z0-9]{16}`.
fn is_bootstrap_token(s: &str) -> bool {
    let ok = |p: &str, n: usize| {
        p.len() == n
            && p.bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    };
    s.split_once('.')
        .is_some_and(|(id, secret)| ok(id, 6) && ok(secret, 16))
}

fn is_sha256_digest(s: &str) -> bool {
    s.strip_prefix("sha256:")
        .is_some_and(|h| h.len() == 64 && h.bytes().all(|c| c.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case("a", true)]
    #[case("edge-01", true)]
    #[case("-a", false)]
    #[case("A", false)]
    #[case("", false)]
    fn dns_label(#[case] s: &str, #[case] ok: bool) {
        assert_eq!(is_dns_label(s), ok);
    }

    #[rstest]
    #[case("v1.34.1", true)]
    #[case("v1.34.1+rke2r1", true)]
    #[case("1.34.1", false)]
    #[case("v1.34", false)]
    fn kube_version(#[case] s: &str, #[case] ok: bool) {
        assert_eq!(is_kube_version(s), ok);
    }

    #[rstest]
    #[case("10.42.0.0/16", true)]
    #[case("fd00::/64", true)]
    #[case("10.0.0.0/33", false)]
    #[case("10.0.0.0", false)]
    fn cidr(#[case] s: &str, #[case] ok: bool) {
        assert_eq!(is_cidr(s), ok);
    }

    #[rstest]
    #[case("10.42.0.0/16", "10.42.0.0/16", true)]
    #[case("10.42.0.0/15", "10.43.0.0/16", true)]
    #[case("10.43.128.0/17", "10.43.0.0/16", true)]
    #[case("0.0.0.0/0", "10.43.0.0/16", true)]
    #[case("10.42.0.0/16", "10.43.0.0/16", false)]
    #[case("fd00:42::/48", "fd00:42:0:1::/112", true)]
    #[case("fd00:42::/56", "fd00:43::/112", false)]
    #[case("0.0.0.0/0", "fd00:43::/112", false)]
    fn overlapping_networks(#[case] pods: &str, #[case] services: &str, #[case] overlap: bool) {
        let n = ClusterNetwork {
            pod_cidr: pods.into(),
            service_cidr: services.into(),
        };
        let mut v = Validator::default();
        v.network("spec.cluster.network", &n);
        assert_eq!(v.out.iter().any(|f| f.code == "cidr.overlap"), overlap);
        // A running cluster cannot change its networks: only equal ones are
        // refused, or no command would accept its kit any more.
        let refused = v.out.iter().any(|f| f.severity == Severity::Error);
        assert_eq!(refused, pods == services);
    }

    #[rstest]
    #[case("abcdef.0123456789abcdef", true)]
    #[case("ABCDEF.0123456789abcdef", false)]
    #[case("abcdef0123456789abcdef", false)]
    #[case("abcde.0123456789abcdefg", false)]
    fn bootstrap_token(#[case] s: &str, #[case] ok: bool) {
        assert_eq!(is_bootstrap_token(s), ok);
    }

    #[test]
    fn mac() {
        assert!(is_mac("aa:bb:cc:00:11:22"));
        assert!(!is_mac("aa-bb-cc-00-11-22"));
        assert!(!is_mac("aa:bb:cc:00:11"));
    }
}

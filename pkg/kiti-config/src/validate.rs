// SPDX-License-Identifier: Apache-2.0
//! Semantic validation: rules that a type system cannot express.
//!
//! Every finding has a stable `code` (for docs and suppression later), a
//! field `path` and a message. Validation never stops at the first
//! problem: users get the full list in one run.

use std::collections::HashSet;
use std::fmt;
use std::net::IpAddr;

use kiti_api::SecretRef;
use kiti_api::v1alpha1::{
    API_VERSION, CapiCluster, CapiInfrastructure, Cluster, ClusterNetwork, CpuManagerPolicy, Kit,
    Node, Os, RegistryBackend, Role,
};
use serde::Serialize;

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
        if !c.uses_nodes() && !nodes.is_empty() {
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
                None => self.error(
                    "os.bmc",
                    format!("{p}.bmc"),
                    "required: kiti network-boots machines through their BMC",
                ),
                Some(b) => {
                    let scheme = b.address.split_once("://").map_or("", |(s, _)| s);
                    let ok = match b.protocol {
                        kiti_api::v1alpha1::BmcProtocol::Ipmi => scheme == "ipmi",
                        _ => matches!(
                            scheme.split_once('+').map_or(scheme, |(f, t)| {
                                if matches!(t, "http" | "https") { f } else { "" }
                            }),
                            "redfish" | "redfish-virtualmedia" | "http" | "https"
                        ),
                    };
                    if !ok {
                        self.error(
                            "os.bmc.address",
                            format!("{p}.bmc.address"),
                            "expected redfish[+http|+https]://host/redfish/v1/Systems/<id> or ipmi://host",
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
            match &cm.reserved_cpus {
                Some(c) if !is_cpu_list(c) => self.error(
                    "cpu-manager.cpus",
                    path,
                    format!("`{c}` is not a CPU list like `0-1,4`"),
                ),
                None if cm.policy == CpuManagerPolicy::Static => self.error(
                    "cpu-manager.reserved",
                    path,
                    "the static policy needs CPUs reserved for system daemons",
                ),
                _ => {}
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

fn is_cidr(s: &str) -> bool {
    let Some((ip, prefix)) = s.split_once('/') else {
        return false;
    };
    let (Ok(ip), Ok(prefix)) = (ip.parse::<IpAddr>(), prefix.parse::<u8>()) else {
        return false;
    };
    prefix <= if ip.is_ipv4() { 32 } else { 128 }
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

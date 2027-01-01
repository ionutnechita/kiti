// SPDX-License-Identifier: Apache-2.0
//! `kiti doctor`: is the Day-0 host (and the kit) ready? Every check only
//! reads: nothing is started, written, generated or trusted on first use.

use std::error::Error as StdError;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kiti_api::v1alpha1::{
    BmcProtocol, CapiInfrastructure, Cluster, ContainerRuntime, Node, Os, ProvisioningNetwork,
    RegistryBackend,
};
use kiti_config::{LoadedKit, Loader, Severity};
use kiti_container::{ContainerStatus, Runtime, RuntimeKind, RuntimePreference};
use kiti_core::Workspace;
use kiti_exec::{Cmd, ExecError, Local, Transport};
use kiti_nodes::{Arch, UnknownHosts};
use kiti_ssh::{SshError, SshTransport};
use secrecy::ExposeSecret;

use crate::check::{self, Check, DoctorReport, ids};

/// Deadline of one group of checks (one node, one BMC, …).
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);
const TCP_TIMEOUT: Duration = Duration::from_secs(5);
const SSH_TIMEOUT: Duration = Duration::from_secs(10);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(8);

type Group = Pin<Box<dyn Future<Output = Vec<Check>> + Send>>;

/// Run every check that applies. Without `kit`, only the host is checked
/// (disk space in `host_dir`). A kit that does not load is a failed
/// `kit.load` check, not an error.
pub async fn run(kit: Option<&Path>, host_dir: &Path) -> DoctorReport {
    let loaded = kit.map(|p| Loader::new().load(p));
    let (name, local_cluster, dir) = match &loaded {
        Some(Ok(l)) => (
            Some(l.kit.metadata.name.clone()),
            matches!(l.kit.spec.cluster, Cluster::Kind(_) | Cluster::Capi(_)),
            l.base_dir.clone(),
        ),
        _ => (None, false, host_dir.to_owned()),
    };
    let runtime = match &loaded {
        Some(Ok(l)) => l.kit.spec.host.container_runtime,
        _ => ContainerRuntime::Auto,
    };
    let host: Vec<Group> = vec![
        timed(ids::HOST_RUNTIME, None, async move {
            vec![runtime_check(runtime).await]
        }),
        timed(
            ids::HOST_DISK,
            None,
            async move { vec![disk_check(&dir).await] },
        ),
        Box::pin(async move { memory_check(local_cluster) }),
        Box::pin(async move { vec![cpu_check()] }),
    ];
    let mut head = Vec::new();
    let mut groups = Vec::new();
    match loaded {
        None => {}
        Some(Err(e)) => head.push(Check::fail(
            ids::KIT_LOAD,
            one_line(&e),
            "run `kiti kit validate` for the full diagnostic",
        )),
        Some(Ok(l)) => {
            head.push(Check::ok(
                ids::KIT_LOAD,
                format!("{} file(s) merged", l.sources.len()),
            ));
            head.extend(kit_checks(&l));
            groups.extend(kit_groups(&Arc::new(l)));
        }
    }
    let (host, kit) = tokio::join!(
        futures::future::join_all(host),
        futures::future::join_all(groups)
    );
    let mut checks: Vec<Check> = host.into_iter().flatten().collect();
    checks.extend(head);
    checks.extend(kit.into_iter().flatten());
    DoctorReport::new(name, checks)
}

/// `fut`, or a failed check `id` when it does not finish in time.
fn timed(
    id: &'static str,
    target: Option<String>,
    fut: impl Future<Output = Vec<Check>> + Send + 'static,
) -> Group {
    Box::pin(async move {
        if let Ok(c) = tokio::time::timeout(CHECK_TIMEOUT, fut).await {
            c
        } else {
            let c = Check::fail(
                id,
                format!("no answer within {}s", CHECK_TIMEOUT.as_secs()),
                "check that it is reachable from the Day-0 host",
            );
            vec![match target {
                Some(t) => c.on(t),
                None => c,
            }]
        }
    })
}

/// An error and its sources on one line.
fn one_line(e: &(dyn StdError + 'static)) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut cur = Some(e);
    while let Some(err) = cur {
        let s = err.to_string();
        if !parts.iter().any(|p| p.contains(&s)) {
            parts.push(s);
        }
        cur = err.source();
    }
    parts.join(": ").replace('\n', " ")
}

fn runtime_pref(r: ContainerRuntime) -> RuntimePreference {
    match r {
        ContainerRuntime::Auto => RuntimePreference::Auto,
        ContainerRuntime::Docker => RuntimePreference::Docker,
        ContainerRuntime::Podman => RuntimePreference::Podman,
    }
}

async fn runtime_check(pref: ContainerRuntime) -> Check {
    match Runtime::connect(runtime_pref(pref)).await {
        Ok(r) => {
            let rootless = if r.is_rootless() { " (rootless)" } else { "" };
            let detail = format!("{} {}{rootless} at {}", r.kind(), r.version(), r.endpoint());
            match restart_hint(&r).await {
                Some(hint) => Check::warn(
                    ids::HOST_RUNTIME,
                    format!("{detail}; containers do not start again after a reboot"),
                    hint,
                ),
                None => Check::ok(ids::HOST_RUNTIME, detail),
            }
        }
        Err(e) => Check::fail(
            ids::HOST_RUNTIME,
            one_line(&e),
            "start Docker or Podman (or set `spec.host.containerRuntime`)",
        ),
    }
}

/// What to do so that the registry is back after a reboot. Podman has no
/// daemon: a unit it ships starts the containers, when it is enabled. Without
/// systemd, or with Podman on another host, there is nothing to say.
async fn restart_hint(r: &Runtime) -> Option<String> {
    use std::os::unix::fs::MetadataExt as _;
    const UNIT: &str = "podman-restart.service";
    if r.kind() != RuntimeKind::Podman || !r.endpoint().contains("unix://") {
        return None;
    }
    let run = async |argv: &[&str]| {
        let cmd = Cmd::new(argv.iter().copied()).timeout(COMMAND_TIMEOUT);
        let out = Local::default().exec(&cmd).await.ok()?;
        Some(out.stdout_str().trim().to_owned())
    };
    let mut todo = Vec::new();
    if r.is_rootless() {
        if run(&["systemctl", "--user", "is-enabled", UNIT]).await? == "disabled" {
            todo.push(format!("`systemctl --user enable {UNIT}`"));
        }
        // Without it the user's services only run while logged in.
        let uid = std::fs::metadata("/proc/self").ok()?.uid().to_string();
        let linger = [
            "loginctl",
            "show-user",
            &*uid,
            "--property=Linger",
            "--value",
        ];
        if run(&linger).await? == "no" {
            todo.push("`loginctl enable-linger`".to_owned());
        }
    } else if run(&["systemctl", "is-enabled", UNIT]).await? == "disabled" {
        todo.push(format!("`sudo systemctl enable {UNIT}`"));
    }
    (!todo.is_empty()).then(|| format!("run {}", todo.join(" and ")))
}

async fn disk_check(dir: &Path) -> Check {
    let shown = dir.display().to_string();
    let cmd = Cmd::new(["df", "-Pk", "--", shown.as_str()]).timeout(COMMAND_TIMEOUT);
    match Local::default().exec(&cmd).await {
        Ok(out) if out.success() => match check::parse_df(&out.stdout_str()) {
            Some(free) => check::disk(&shown, free),
            None => Check::warn(ids::HOST_DISK, "cannot parse `df` output", "check `df -Pk`"),
        },
        Ok(out) => Check::warn(
            ids::HOST_DISK,
            format!(
                "`df` failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
            "check the workspace directory exists",
        ),
        Err(e) => Check::warn(ids::HOST_DISK, one_line(&e), "install `df` (coreutils)"),
    }
}

fn cpu_check() -> Check {
    let n = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    check::cpu(n, std::env::consts::ARCH)
}

/// Read a `/proc/net` table; empty when unavailable (not Linux).
fn proc_net(names: &[&str], udp: bool) -> std::collections::BTreeSet<u16> {
    names
        .iter()
        .filter_map(|n| std::fs::read_to_string(format!("/proc/net/{n}")).ok())
        .flat_map(|t| check::bound_ports(&t, udp))
        .collect()
}

/// Ports Ironic (bare metal) and KIND (`portMappings`) bind on the host,
/// unless kiti's own containers already hold them.
async fn port_checks(l: &LoadedKit) -> Vec<Check> {
    let ws = Workspace::new(&l.base_dir);
    let runtime = Runtime::connect(runtime_pref(l.kit.spec.host.container_runtime))
        .await
        .ok();
    let running = |name: String| {
        let rt = runtime.as_ref();
        async move {
            match rt {
                Some(r) => r
                    .inspect_state(&name)
                    .await
                    .is_ok_and(|s| s.status == ContainerStatus::Running),
                None => false,
            }
        }
    };
    let tcp = proc_net(&["tcp", "tcp6"], false);
    let udp = proc_net(&["udp", "udp6"], true);
    let mut out = Vec::new();
    if let Some(net) = network_of(l) {
        let wanted = [
            check::WantedPort {
                port: net.api_port(),
                udp: false,
                what: "Ironic API",
            },
            check::WantedPort {
                port: net.http_port(),
                udp: false,
                what: "Ironic HTTP (iPXE)",
            },
            check::WantedPort {
                port: 67,
                udp: true,
                what: "DHCP",
            },
            check::WantedPort {
                port: 69,
                udp: true,
                what: "TFTP",
            },
        ];
        let [ironic, _, _] = kiti_ironic::container_names(&ws.id());
        let ours = running(ironic).await.then_some("kiti's Ironic");
        out.extend(check::ports(&wanted, &tcp, &udp, ours));
    }
    if let Cluster::Kind(k) = &l.kit.spec.cluster {
        let wanted: Vec<check::WantedPort> = k
            .port_mappings
            .iter()
            .map(|m| check::WantedPort {
                port: m.host_port,
                udp: m.protocol == kiti_api::v1alpha1::Protocol::Udp,
                what: "KIND host port",
            })
            .collect();
        let cp = format!("{}-control-plane", l.kit.metadata.name);
        let ours = running(cp).await.then_some("the kit's KIND cluster");
        out.extend(check::ports(&wanted, &tcp, &udp, ours));
    }
    out
}

fn memory_check(local_cluster: bool) -> Vec<Check> {
    let c = match std::fs::read_to_string("/proc/meminfo")
        .ok()
        .as_deref()
        .and_then(check::parse_meminfo)
    {
        Some((avail, total)) => check::memory(avail, total, local_cluster),
        None => Check::warn(
            ids::HOST_MEMORY,
            "cannot read /proc/meminfo",
            "doctor reads memory on Linux only",
        ),
    };
    vec![c]
}

/// Synchronous kit checks: validation, catalogs, workspace and PKI.
fn kit_checks(l: &LoadedKit) -> Vec<Check> {
    let mut out = vec![validation(l)];
    out.push(match kiti_service::selected(l) {
        Ok(s) => Check::ok(
            ids::SERVICES_CATALOG,
            format!(
                "{} catalog(s) pinned by digest, {} service(s) selected",
                l.kit.spec.services.catalogs.len() + 1,
                s.len()
            ),
        ),
        Err(e) => Check::fail(
            ids::SERVICES_CATALOG,
            one_line(&e),
            "pin every chart and manifest by `@sha256:` or `digest`; select only catalog services",
        ),
    });
    let ws = Workspace::new(&l.base_dir);
    out.push(match kiti_day0::Day0State::load(&ws.run_dir()) {
        Ok(Some(s)) if s.kit != l.kit.metadata.name => Check::warn(
            ids::WORKSPACE,
            format!(
                "initialized for kit `{}`, not `{}`",
                s.kit, l.kit.metadata.name
            ),
            "one workspace holds one kit: use its own directory",
        ),
        Ok(Some(s)) => Check::ok(
            ids::WORKSPACE,
            format!(
                "initialized (id {}, registry {})",
                s.workspace_id, s.registry
            ),
        ),
        Ok(None) => Check::ok(
            ids::WORKSPACE,
            format!(
                "not initialized yet: `kiti init` sets up {}",
                ws.state_dir().display()
            ),
        ),
        Err(e) => Check::fail(
            ids::WORKSPACE,
            one_line(&e),
            "repair or remove the workspace state (`kiti deinit --purge`, then `kiti init`)",
        ),
    });
    out.extend(certificates(&ws));
    out.extend(ca_checks(l, &ws));
    if let Some(net) = &network_of(l) {
        out.push(check::dhcp_range(net));
    }
    // KIND nodes are containers: `KubeVirt` uses the host's /dev/kvm.
    if matches!(l.kit.spec.cluster, Cluster::Kind(_)) && wants_kvm(l) {
        let probe = if Path::new("/dev/kvm").exists() {
            "kvm"
        } else if std::fs::read_to_string("/proc/cpuinfo")
            .is_ok_and(|c| c.split_whitespace().any(|w| w == "vmx" || w == "svm"))
        {
            "cpu"
        } else {
            "none"
        };
        out.push(check::kvm("host", probe));
    }
    out
}

/// A `KubeVirt` service is selected.
fn wants_kvm(l: &LoadedKit) -> bool {
    l.kit
        .spec
        .services
        .selected
        .iter()
        .any(|s| s.enabled && matches!(s.name.as_str(), "kubevirt" | "kubevirt-operator"))
}

/// An SR-IOV policy hands VFs to pods through `vfio-pci`.
fn wants_iommu(l: &LoadedKit) -> bool {
    l.kit.spec.extensions.sriov.as_ref().is_some_and(|s| {
        s.policies
            .iter()
            .any(|p| p.device_type == kiti_api::v1alpha1::SriovDeviceType::VfioPci)
    })
}

fn validation(l: &LoadedKit) -> Check {
    let findings = kiti_config::validate(&l.kit);
    let errors = findings
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .count();
    let warnings = findings.len() - errors;
    let first = findings
        .first()
        .map(ToString::to_string)
        .unwrap_or_default();
    let more = if findings.len() > 1 {
        format!(" (+{} more)", findings.len() - 1)
    } else {
        String::new()
    };
    let hint = "run `kiti kit validate` for every finding";
    if errors > 0 {
        Check::fail(ids::KIT_VALID, format!("{first}{more}"), hint)
    } else if warnings > 0 {
        Check::warn(ids::KIT_VALID, format!("{first}{more}"), hint)
    } else {
        Check::ok(ids::KIT_VALID, "no findings")
    }
}

/// The CA and every leaf bundle in the workspace PKI.
pub(crate) fn certificate_files(ws: &Workspace) -> Vec<(String, std::path::PathBuf)> {
    let pki = ws.pki_dir();
    let mut out = Vec::new();
    let ca = pki.join(kiti_pki::CA_DIR).join(kiti_pki::CA_CERT);
    if ca.exists() {
        out.push(("ca".to_owned(), ca));
    }
    let Ok(dir) = std::fs::read_dir(&pki) else {
        return out;
    };
    let mut leaves: Vec<_> = dir
        .filter_map(Result::ok)
        .filter(|e| e.file_name() != kiti_pki::CA_DIR)
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                e.path().join(kiti_pki::TLS_CERT),
            )
        })
        .filter(|(_, p)| p.exists())
        .collect();
    leaves.sort();
    out.extend(leaves);
    out
}

fn certificates(ws: &Workspace) -> Vec<Check> {
    let now = time::OffsetDateTime::now_utc();
    certificate_files(ws)
        .into_iter()
        .map(|(name, path)| {
            match std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|pem| kiti_pki::CertInfo::from_pem(&pem).map_err(|e| e.to_string()))
            {
                Ok(info) => check::certificate(&name, info.not_before, info.not_after, now),
                Err(e) => Check::fail(
                    ids::PKI_CERT,
                    format!("{}: {e}", path.display()),
                    "remove the damaged bundle; `kiti init` issues it again",
                )
                .on(name),
            }
        })
        .collect()
}

/// `pki.ca`: path length and expiry of the workspace CA and of the
/// cluster issuer intermediate, when they exist.
fn ca_checks(l: &LoadedKit, ws: &Workspace) -> Vec<Check> {
    let pki = kiti_pki::Pki::for_workspace(ws);
    let info = |p: std::path::PathBuf| {
        std::fs::read_to_string(p)
            .ok()
            .and_then(|pem| kiti_pki::CertInfo::from_pem(&pem).ok())
    };
    let Some(ca) = info(pki.ca_dir().join(kiti_pki::CA_CERT)) else {
        return Vec::new();
    };
    let issuer = pki
        .bundle_dir(kiti_service::ISSUER_BUNDLE)
        .ok()
        .and_then(|d| info(d.join(kiti_pki::TLS_CERT)));
    let cert_manager = l
        .kit
        .spec
        .services
        .selected
        .iter()
        .any(|s| s.enabled && s.name == kiti_extensions::CERT_MANAGER);
    let issuer_missing = cert_manager && issuer.is_none() && l.kit.spec.host.pki.issuer.is_none();
    let now = time::OffsetDateTime::now_utc();
    let mut out = vec![check::ca_limits(
        "ca",
        ca.path_len,
        ca.not_after,
        issuer_missing,
        now,
    )];
    if let Some(i) = issuer {
        out.push(check::ca_limits(
            kiti_service::ISSUER_BUNDLE,
            i.path_len,
            i.not_after,
            false,
            now,
        ));
    }
    out
}

/// The provisioning network of the kit (OS provisioning or Metal3).
fn network_of(l: &LoadedKit) -> Option<ProvisioningNetwork> {
    if let Some(Os::Pxe(p)) = &l.kit.spec.os {
        return Some(p.network.clone());
    }
    if let Cluster::Capi(c) = &l.kit.spec.cluster {
        let CapiInfrastructure::Metal3(m) = &c.infrastructure;
        return Some(m.provisioning.clone());
    }
    None
}

/// Asynchronous kit checks, each group concurrent with the others.
fn kit_groups(l: &Arc<LoadedKit>) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    if l.kit.spec.registry.backend != RegistryBackend::External {
        let k = l.clone();
        out.push(timed(ids::REGISTRY_PORT, None, async move {
            vec![registry_port(&k).await]
        }));
    }
    let k = l.clone();
    out.push(timed(ids::REGISTRY_REACHABLE, None, async move {
        registry_reachable(&k).await.into_iter().collect()
    }));
    let k = l.clone();
    out.push(timed(ids::HOST_PORTS, None, async move {
        port_checks(&k).await
    }));
    if let Some(net) = network_of(l) {
        out.push(timed(
            ids::PROVISIONING_INTERFACE,
            Some(net.interface.clone()),
            async move { vec![interface_check(&net).await] },
        ));
    }
    let bare_metal = network_of(l).is_some();
    let capi = matches!(l.kit.spec.cluster, Cluster::Capi(_));
    let pxe = matches!(l.kit.spec.os, Some(Os::Pxe(_)));
    let provisioned: Vec<String> = kiti_os::provisioned(l)
        .into_iter()
        .map(|p| p.name)
        .collect();
    for node in &l.kit.spec.nodes {
        if bare_metal && node.bmc.is_some() {
            let (k, n) = (l.clone(), node.clone());
            out.push(timed(ids::NODE_BMC, Some(n.name.clone()), async move {
                vec![bmc_check(&k, &n).await]
            }));
        }
        // Cluster API machines and not yet installed PXE nodes have no OS
        // to log in to.
        let installed = !pxe || provisioned.contains(&node.name);
        if node.ssh.is_some() && !capi && installed {
            let (k, n) = (l.clone(), node.clone());
            out.push(timed(ids::NODE_SSH, Some(n.name.clone()), async move {
                node_checks(&k, &n).await
            }));
        }
    }
    out
}

/// The address the registry listens on.
fn registry_host(l: &LoadedKit) -> Option<IpAddr> {
    let ws = Workspace::new(&l.base_dir);
    if let Ok(Some(s)) = kiti_day0::Day0State::load(&ws.run_dir()) {
        return Some(s.host_address);
    }
    l.kit
        .spec
        .host
        .address
        .or_else(|| kiti_core::net::default_route_address().ok())
}

async fn registry_port(l: &LoadedKit) -> Check {
    let port = l.kit.spec.registry.port;
    let Some(host) = registry_host(l) else {
        return Check::fail(
            ids::REGISTRY_PORT,
            "cannot determine the Day-0 host address",
            "set `spec.host.address`",
        );
    };
    let addr = SocketAddr::new(host, port);
    let open = matches!(
        tokio::time::timeout(TCP_TIMEOUT, tokio::net::TcpStream::connect(addr)).await,
        Ok(Ok(_))
    );
    if !open {
        return Check::ok(ids::REGISTRY_PORT, format!("{addr} is free"));
    }
    let ws = Workspace::new(&l.base_dir);
    let ours = if l.kit.spec.registry.backend == RegistryBackend::Harbor {
        kiti_day0::harbor_for(&ws)
            .running()
            .await
            .unwrap_or(false)
            .then(|| kiti_day0::harbor_for(&ws).project().to_owned())
    } else {
        let name = kiti_day0::registry_container_name(&ws);
        match Runtime::connect(runtime_pref(l.kit.spec.host.container_runtime)).await {
            Ok(r) => r
                .inspect_state(&name)
                .await
                .is_ok_and(|s| s.status == ContainerStatus::Running)
                .then_some(name),
            Err(_) => None,
        }
    };
    match ours {
        Some(c) => Check::ok(
            ids::REGISTRY_PORT,
            format!("{addr} is held by kiti's registry `{c}`"),
        ),
        None => Check::fail(
            ids::REGISTRY_PORT,
            format!("{addr} is in use by another process"),
            "stop that process or choose another `spec.registry.port`",
        ),
    }
}

/// Only once `kiti init` ran: TLS against the workspace CA, anonymous
/// access refused, the stored credentials accepted.
async fn registry_reachable(l: &LoadedKit) -> Option<Check> {
    let access = match kiti_day0::existing_registry_access(l) {
        Ok(Some(a)) => a,
        Ok(None) => return None,
        Err(e) => {
            return Some(Check::fail(
                ids::REGISTRY_REACHABLE,
                one_line(&e),
                "run `kiti init` again",
            ));
        }
    };
    let url = format!("https://{}", access.host);
    if l.kit.spec.registry.backend == RegistryBackend::External {
        return Some(Check::ok(
            ids::REGISTRY_REACHABLE,
            format!("external registry {url}: not probed"),
        ));
    }
    let ca = access.ca_pem.unwrap_or_default();
    let opts = kiti_registry::ProbeOptions {
        timeout: Duration::from_secs(5),
        interval: Duration::from_millis(500),
    };
    Some(
        match kiti_registry::probe(&url, &ca, &access.credentials, &opts).await {
            Ok(()) => Check::ok(
                ids::REGISTRY_REACHABLE,
                format!("{url}: TLS verified, credentials accepted"),
            ),
            Err(e) => Check::fail(
                ids::REGISTRY_REACHABLE,
                one_line(&e),
                "`kiti init` starts and verifies the registry",
            ),
        },
    )
}

async fn interface_check(net: &ProvisioningNetwork) -> Check {
    let cmd = Cmd::new(["ip", "-j", "addr", "show", "dev", net.interface.as_str()])
        .timeout(COMMAND_TIMEOUT);
    match Local::default().exec(&cmd).await {
        Ok(out) if out.success() => {
            let found = check::parse_ip_addr(&out.stdout_str());
            check::interface(net, found.as_ref())
        }
        Ok(_) => check::interface(net, None),
        Err(e) => Check::fail(
            ids::PROVISIONING_INTERFACE,
            one_line(&e),
            "install iproute2 (`ip`)",
        )
        .on(&net.interface),
    }
}

/// Redfish: the service root answers (TLS verified unless `insecure`),
/// then the system resource with the kit's credentials. IPMI is not probed.
async fn bmc_check(l: &LoadedKit, node: &Node) -> Check {
    let bmc = node.bmc.as_ref().expect("checked by the caller");
    let fail = |d: String, h: &str| Check::fail(ids::NODE_BMC, d, h).on(&node.name);
    if !bmc.protocol.is_redfish() {
        let kind = if bmc.protocol == BmcProtocol::Ipmi {
            "IPMI"
        } else {
            "iRMC"
        };
        return Check::ok(ids::NODE_BMC, format!("{kind} BMC: not probed")).on(&node.name);
    }
    let password = match bmc.password.resolve(&l.base_dir) {
        Ok(p) => p,
        Err(e) => return fail(one_line(&e), "make `bmc.password` resolvable"),
    };
    let mut normalized = bmc.clone();
    normalized.address = kiti_capi::render::bmc_address(bmc);
    let cfg = match kiti_ironic::driver_config(&normalized, &password) {
        Ok(c) => c,
        Err(e) => return fail(one_line(&e), "fix `bmc.address`"),
    };
    let base = cfg.driver_info["redfish_address"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let system = cfg.driver_info["redfish_system_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    drop(cfg);
    kiti_core::tls::ensure_crypto_provider();
    let mut builder = reqwest::Client::builder().timeout(HTTP_TIMEOUT).no_proxy();
    if let Some(f) = &bmc.ca_file {
        let p = l.base_dir.join(f);
        let pem = match std::fs::read(&p) {
            Ok(b) => b,
            Err(e) => return fail(format!("{}: {e}", p.display()), "fix `bmc.caFile`"),
        };
        match reqwest::Certificate::from_pem_bundle(&pem) {
            Ok(certs) if !certs.is_empty() => {
                // Only the kit's CA vouches for the BMC.
                builder = builder.tls_certs_only(certs);
            }
            _ => {
                return fail(
                    format!("{}: no PEM certificate", p.display()),
                    "fix `bmc.caFile`",
                );
            }
        }
    }
    if bmc.insecure {
        // The kit opted out of verification for this BMC (labs).
        builder = builder.tls_danger_accept_invalid_certs(true);
    }
    let client = match builder.build() {
        Ok(c) => c,
        Err(e) => return fail(one_line(&e), "report this as a bug"),
    };
    let tls_hint =
        "set `bmc.caFile` to the CA of the BMC's certificate, or `bmc.insecure: true` (labs only)";
    let root = format!("{base}/redfish/v1/");
    match client.get(&root).send().await {
        Ok(r) if r.status().is_success() || r.status() == reqwest::StatusCode::UNAUTHORIZED => {}
        Ok(r) => {
            return fail(
                format!("{root} returned {}", r.status()),
                "check `bmc.address`",
            );
        }
        Err(e) => {
            let hint = if base.starts_with("https") {
                tls_hint
            } else {
                "check the BMC network from the Day-0 host"
            };
            return fail(format!("{root}: {}", one_line(&e.without_url())), hint);
        }
    }
    let url = format!("{base}{system}");
    let resp = client
        .get(&url)
        .basic_auth(&bmc.username, Some(password.expose_secret()))
        .send()
        .await;
    match resp {
        Ok(r) if r.status().is_success() => {
            let power = r
                .bytes()
                .await
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .and_then(|v| v["PowerState"].as_str().map(str::to_owned))
                .unwrap_or_else(|| "unknown".into());
            Check::ok(
                ids::NODE_BMC,
                format!("{url}: credentials accepted, power {power}"),
            )
            .on(&node.name)
        }
        Ok(r) if matches!(r.status().as_u16(), 401 | 403) => fail(
            format!("{url}: credentials rejected ({})", r.status()),
            "fix `bmc.username` / `bmc.password`",
        ),
        Ok(r) => fail(
            format!("{url} returned {}", r.status()),
            "check the system path (`/redfish/v1/Systems/<id>`) of `bmc.address`",
        ),
        Err(e) => fail(format!("{url}: {}", one_line(&e.without_url())), tls_hint),
    }
}

fn epoch_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

/// TCP, then SSH with the pinned or known host key (never trusting a new
/// one), then sudo, architecture and clock over that session.
async fn node_checks(kit: &LoadedKit, node: &Node) -> Vec<Check> {
    let name = node.name.as_str();
    let ssh = node.ssh.as_ref().expect("checked by the caller");
    let cfg = match kiti_nodes::ssh_config(
        node,
        &kit.kit.spec.nodes,
        &kit.base_dir,
        UnknownHosts::Reject,
    ) {
        Ok(c) => c.connect_timeout(SSH_TIMEOUT).keepalive(None),
        Err(e) => {
            return vec![
                Check::fail(ids::NODE_SSH, one_line(&e), "fix `ssh` of the node").on(name),
            ];
        }
    };
    // Through a jump host only the jump host is reached directly.
    let (tcp_id, host, port) = match &cfg.jump {
        Some(j) => (ids::NODE_JUMP, j.host.clone(), j.port),
        None => (ids::NODE_TCP, node.address.to_string(), ssh.port),
    };
    let addr = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    match tokio::time::timeout(
        TCP_TIMEOUT,
        tokio::net::TcpStream::connect((host.as_str(), port)),
    )
    .await
    {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => {
            return vec![
                Check::fail(
                    tcp_id,
                    format!("{addr}: {e}"),
                    "check the node (or its jump host) is up and its SSH port open",
                )
                .on(name),
            ];
        }
        Err(_) => {
            return vec![
                Check::fail(
                    tcp_id,
                    format!("{addr}: no answer within {}s", TCP_TIMEOUT.as_secs()),
                    "check routing and firewalls between the Day-0 host and the node",
                )
                .on(name),
            ];
        }
    }
    let mut out = vec![Check::ok(tcp_id, format!("{addr} accepts connections")).on(name)];
    let via = cfg
        .jump
        .as_ref()
        .map(|j| format!(" via {}", j.host))
        .unwrap_or_default();
    let pinned = matches!(cfg.host_key_policy, kiti_ssh::HostKeyPolicy::Pinned(_));
    let user = cfg.user.clone();
    let session = match SshTransport::connect(cfg).await {
        Ok(s) => s,
        Err(e) => {
            let (detail, hint) = ssh_failure(&e);
            out.push(Check::fail(ids::NODE_SSH, detail, hint).on(name));
            return out;
        }
    };
    let trust = if pinned { "pinned" } else { "known_hosts" };
    out.push(
        Check::ok(
            ids::NODE_SSH,
            format!("logged in as `{user}`{via}, host key verified ({trust})"),
        )
        .on(name),
    );
    let sudo = session
        .exec(&Cmd::new(["true"]).sudo(true).timeout(COMMAND_TIMEOUT))
        .await;
    out.push(match sudo {
        Ok(o) if o.success() => Check::ok(ids::NODE_SUDO, "passwordless sudo").on(name),
        Ok(o) => Check::fail(
            ids::NODE_SUDO,
            format!(
                "`sudo -n true` failed: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            ),
            format!("allow `{user}` sudo without a password (NOPASSWD)"),
        )
        .on(name),
        Err(e) => Check::fail(ids::NODE_SUDO, one_line(&e), "check the SSH session").on(name),
    });
    let uname = session
        .exec(&Cmd::new(["uname", "-m"]).timeout(COMMAND_TIMEOUT))
        .await;
    out.push(match uname {
        Ok(o) if o.success() => {
            let machine = o.stdout_str();
            match Arch::from_uname(&machine) {
                Some(a) => Check::ok(ids::NODE_ARCH, a.as_str()).on(name),
                None => Check::fail(
                    ids::NODE_ARCH,
                    format!("unsupported architecture `{}`", machine.trim()),
                    "kiti installs amd64 and arm64 nodes",
                )
                .on(name),
            }
        }
        Ok(o) => Check::fail(
            ids::NODE_ARCH,
            format!("`uname -m` exited {:?}", o.code),
            "check the node's shell environment",
        )
        .on(name),
        Err(e) => Check::fail(ids::NODE_ARCH, one_line(&e), "check the SSH session").on(name),
    });
    let before = epoch_now();
    let date = session
        .exec(&Cmd::new(["date", "+%s.%N"]).timeout(COMMAND_TIMEOUT))
        .await;
    let after = epoch_now();
    out.push(
        match date
            .ok()
            .filter(kiti_exec::Output::success)
            .and_then(|o| check::parse_epoch(&o.stdout_str()))
        {
            Some(remote) => check::time_skew(name, check::skew_secs(remote, before, after)),
            None => Check::warn(
                ids::NODE_TIME,
                "cannot read the node's clock",
                "check `date +%s` on the node",
            )
            .on(name),
        },
    );
    let provider = kit.kit.spec.cluster.provider_name();
    if matches!(provider, "kubeadm" | "rke2") {
        out.extend(provider_checks(kit, &session, name, provider).await);
    }
    let probes = [
        (wants_kvm(kit), ids::NODE_KVM, check::KVM_SCRIPT),
        (wants_iommu(kit), ids::NODE_IOMMU, check::IOMMU_SCRIPT),
    ];
    for (wanted, id, script) in probes {
        if !wanted {
            continue;
        }
        let probe = session
            .exec(&Cmd::new(["sh", "-c", script]).timeout(COMMAND_TIMEOUT))
            .await;
        out.push(match probe {
            Ok(o) if o.success() && id == ids::NODE_KVM => check::kvm(name, &o.stdout_str()),
            Ok(o) if o.success() => check::iommu(name, &o.stdout_str()),
            Ok(o) => Check::warn(
                id,
                format!("probe exited {:?}", o.code),
                "check `sh` on the node",
            )
            .on(name),
            Err(e) => Check::fail(id, one_line(&e), "check the SSH session").on(name),
        });
    }
    out
}

/// Swap and the commands and kernel modules the provider needs.
async fn provider_checks(
    kit: &LoadedKit,
    session: &SshTransport,
    name: &str,
    provider: &str,
) -> Vec<Check> {
    let mut out = Vec::new();
    let swaps = session
        .exec(&Cmd::new(["cat", "/proc/swaps"]).timeout(COMMAND_TIMEOUT))
        .await;
    if let Ok(o) = swaps.as_ref()
        && o.success()
    {
        let tolerated = match &kit.kit.spec.cluster {
            Cluster::Kubeadm(k) => {
                k.disable_swap
                    || (k
                        .ignore_preflight_errors
                        .iter()
                        .any(|e| e.eq_ignore_ascii_case("swap") || e == "all")
                        && k.kubelet.get("failSwapOn") == Some(&serde_json::Value::Bool(false)))
            }
            _ => false,
        };
        out.push(check::swap(name, &o.stdout_str(), provider, tolerated));
    }
    let (cmds, mods) = check::prerequisites(provider);
    let mut argv = vec![
        "sh".to_owned(),
        "-c".into(),
        check::PREREQ_SCRIPT.into(),
        "sh".into(),
    ];
    argv.extend(cmds.iter().map(|g| g.join(",")));
    argv.push("--".into());
    argv.extend(mods.iter().map(|m| (*m).to_owned()));
    let probe = session.exec(&Cmd::new(argv).timeout(COMMAND_TIMEOUT)).await;
    out.push(match probe {
        Ok(o) if o.success() => check::prereq(name, &o.stdout_str()),
        Ok(o) => Check::warn(
            ids::NODE_PREREQ,
            format!("probe exited {:?}", o.code),
            "check `sh` on the node",
        )
        .on(name),
        Err(e) => Check::fail(ids::NODE_PREREQ, one_line(&e), "check the SSH session").on(name),
    });
    out
}

/// One line and a hint for a failed SSH login.
fn ssh_failure(e: &ExecError) -> (String, String) {
    let Some(outer) = kiti_ssh::ssh_error(e) else {
        return (one_line(e), "check `ssh` of the node".into());
    };
    let s = outer.innermost();
    let (detail, hint) = describe_ssh(s);
    match outer {
        SshError::Jump { jump, .. } => (
            format!("jump host {jump}: {detail}"),
            format!("{hint} (for the jump host: `ssh.jump`)"),
        ),
        _ => (detail, hint),
    }
}

fn describe_ssh(s: &SshError) -> (String, String) {
    match s {
        SshError::HostKeyUnknown { fingerprint, .. } => (
            format!("unknown host key {fingerprint}"),
            "verify the fingerprint out of band, then pin it as `ssh.hostKey` or add it to \
             known_hosts; doctor never accepts unknown keys"
                .into(),
        ),
        SshError::HostKeyMismatch {
            fingerprint,
            expected,
            ..
        } => (
            format!("host key mismatch: presented {fingerprint}, expected {expected}"),
            "the node was reinstalled or the connection is intercepted: verify before \
             updating the trusted key"
                .into(),
        ),
        SshError::Auth { user, method } => (
            format!("authentication as `{user}` with {method} was rejected"),
            "check `ssh.user` and `ssh.key` / `ssh.password`".into(),
        ),
        other if other.is_host_key_error() => (
            one_line(other),
            "fix the trusted host key (`ssh.hostKey` or known_hosts)".into(),
        ),
        other => (one_line(other), "check the node's SSH server".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CheckStatus;

    fn write_kit(dir: &Path, yaml: &str) -> std::path::PathBuf {
        let p = dir.join("kit.yaml");
        std::fs::write(&p, yaml).unwrap();
        p
    }

    #[tokio::test]
    async fn unloadable_kit_is_a_failed_check() {
        let d = tempfile::tempdir().unwrap();
        let p = write_kit(d.path(), "apiVersion: nope\n");
        let r = run(Some(&p), d.path()).await;
        let load = r.checks.iter().find(|c| c.id == ids::KIT_LOAD).unwrap();
        assert_eq!(load.status, CheckStatus::Fail);
        assert!(r.failed());
        assert!(r.checks.iter().any(|c| c.id == ids::HOST_MEMORY));
        // Never writes into the workspace.
        assert!(!d.path().join(".kiti").exists());
    }

    #[tokio::test]
    async fn kit_checks_are_read_only() {
        let d = tempfile::tempdir().unwrap();
        let p = write_kit(
            d.path(),
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: t}\nspec:\n  \
             host: {address: 127.0.0.1}\n  registry: {port: 1}\n  cluster: {provider: kind}\n",
        );
        let r = run(Some(&p), d.path()).await;
        let by_id = |id| r.checks.iter().find(|c| c.id == id).unwrap();
        assert_eq!(by_id(ids::KIT_LOAD).status, CheckStatus::Ok);
        assert_eq!(by_id(ids::KIT_VALID).status, CheckStatus::Ok);
        assert_eq!(by_id(ids::SERVICES_CATALOG).status, CheckStatus::Ok);
        let ws = by_id(ids::WORKSPACE);
        assert!(ws.detail.starts_with("not initialized"), "{ws:?}");
        assert_eq!(by_id(ids::REGISTRY_PORT).detail, "127.0.0.1:1 is free");
        // Not initialized: no registry probe, nothing generated.
        assert!(r.checks.iter().all(|c| c.id != ids::REGISTRY_REACHABLE));
        assert!(!d.path().join(".kiti").exists());
    }

    #[test]
    fn certificates_in_the_workspace() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::new(d.path());
        let pki = kiti_pki::Pki::for_workspace(&ws);
        let ca = pki.ensure_ca(&kiti_pki::CaOptions::default()).unwrap();
        let opts = kiti_pki::LeafOptions::new("r", kiti_pki::Usage::ServerAuth).dns("localhost");
        pki.ensure_leaf(&ca, "registry", &opts).unwrap();
        let checks = certificates(&ws);
        let names: Vec<_> = checks
            .iter()
            .map(|c| c.target.as_deref().unwrap())
            .collect();
        assert_eq!(names, ["ca", "registry"]);
        assert!(
            checks.iter().all(|c| c.status == CheckStatus::Ok),
            "{checks:?}"
        );
    }

    #[test]
    fn error_chains_fit_one_line() {
        let e = std::io::Error::other("outer\nline");
        assert_eq!(one_line(&e), "outer line");
    }
}

// SPDX-License-Identifier: Apache-2.0
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use kiti_api::v1alpha1::{ContainerRuntime, Kit, RegistryBackend};
use kiti_config::LoadedKit;
use kiti_container::{EnsureOutcome, PullPolicy, Runtime, RuntimeKind, RuntimePreference};
use kiti_core::Workspace;
use kiti_core::fs::{MODE_DIR_PRIVATE, MODE_PUBLIC, MODE_SECRET, ensure_dir, write_atomic};
use kiti_pki::{LeafOptions, LeafStatus, Pki, Usage};
use kiti_registry::{
    Credentials, Harbor, HarborLayout, HarborSettings, ProbeOptions, RegistryError, ZotLayout,
};
use secrecy::ExposeSecret;
use serde::Serialize;

use crate::error::io;
use crate::{Day0Error, Day0State, StartedWith};

#[derive(Clone, Debug)]
pub struct InitOptions {
    pub pull: PullPolicy,
    pub probe_timeout: Duration,
}

impl Default for InitOptions {
    fn default() -> Self {
        Self {
            pull: PullPolicy::IfNotPresent,
            probe_timeout: Duration::from_mins(1),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryReport {
    pub backend: String,
    /// `https://host:port`.
    pub url: String,
    pub username: String,
    /// Where the generated password is stored, when kiti generated it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password_file: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    /// What happened to the container (`created`, `unchanged`, …).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitReport {
    pub kit: String,
    pub workspace: PathBuf,
    pub workspace_id: String,
    pub host_address: IpAddr,
    pub ca_certificate: PathBuf,
    pub ca_spki_sha256: String,
    pub registry: RegistryReport,
}

/// Prepare the Day-0 host for `loaded`. Safe to run repeatedly: existing
/// PKI and containers are reused when still correct.
pub async fn init(loaded: &LoadedKit, opts: &InitOptions) -> Result<InitReport, Day0Error> {
    let kit = &loaded.kit;
    let ws = Workspace::new(&loaded.base_dir);
    for dir in [ws.state_dir(), ws.run_dir(), secrets_dir(&ws)] {
        ensure_dir(&dir, MODE_DIR_PRIVATE).map_err(io(&dir))?;
    }

    let host = match kit.spec.host.address {
        Some(a) => a,
        None => kiti_core::net::default_route_address().map_err(Day0Error::Address)?,
    };
    tracing::info!(%host, "Day-0 host address");

    let pki = Pki::for_workspace(&ws);
    let ca = crate::pki::workspace_ca(loaded, &pki)?;
    let registry = match kit.spec.registry.backend {
        RegistryBackend::Zot => local_zot(loaded, &ws, &pki, &ca, host, opts).await?,
        RegistryBackend::Harbor => local_harbor(loaded, &ws, &pki, &ca, host, opts).await?,
        RegistryBackend::External => RegistryReport {
            backend: "external".into(),
            url: kit
                .spec
                .registry
                .url
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
            username: kit.spec.registry.username.clone(),
            password_file: None,
            container: None,
            action: None,
        },
    };

    let spki = ca.spki_sha256()?;
    Day0State {
        kit: kit.metadata.name.clone(),
        workspace_id: ws.id(),
        host_address: host,
        ca_spki_sha256: spki.clone(),
        registry: registry
            .url
            .trim_start_matches("https://")
            .trim_end_matches('/')
            .to_owned(),
        registry_username: registry.username.clone(),
    }
    .save(&ws.run_dir())?;

    let reg = &kit.spec.registry;
    if reg.backend == RegistryBackend::Harbor && reg.trivy {
        crate::trivy::seed(loaded, &harbor_for(&ws)).await?;
    }

    Ok(InitReport {
        kit: kit.metadata.name.clone(),
        workspace: ws.root().to_owned(),
        workspace_id: ws.id(),
        host_address: host,
        ca_certificate: ca.cert_path().to_owned(),
        ca_spki_sha256: spki,
        registry,
    })
}

async fn local_zot(
    loaded: &LoadedKit,
    ws: &Workspace,
    pki: &Pki,
    ca: &kiti_pki::Ca,
    host: IpAddr,
    opts: &InitOptions,
) -> Result<RegistryReport, Day0Error> {
    let kit = &loaded.kit;
    let reg = &kit.spec.registry;
    let RegistryFiles {
        creds,
        pw_file,
        generated,
        started,
        ..
    } = zot_files(loaded, ws, pki, ca, host)?;
    let layout = zot_layout(ws, pki)?;

    // Container.
    let runtime = Runtime::connect(runtime_pref(kit)).await?;
    tracing::info!(kind = ?runtime.kind(), version = runtime.version(), "container runtime");
    let name = registry_container_name(ws);
    let spec = kiti_registry::zot_container(
        &name,
        &ws.id(),
        &layout,
        host,
        reg.port,
        &runtime
            .owner_of(&ws.state_dir())
            .map_err(io(&ws.state_dir()))?,
    );
    runtime
        .ensure_image(kiti_registry::ZOT_IMAGE, opts.pull, None)
        .await?;
    let mut outcome = runtime.ensure_running(&spec).await?;
    if let Some(digests) = started.restart_needed()? {
        if matches!(outcome, EnsureOutcome::Unchanged) {
            // Same container, new certificate or configuration on disk:
            // restart to load it.
            runtime.stop(&name, Duration::from_secs(10)).await?;
            outcome = runtime.ensure_running(&spec).await?;
        }
        started.save(&digests)?;
    }
    runtime.wait_healthy(&name, Duration::from_secs(30)).await?;

    let url = format!("https://{}", socket(host, reg.port));
    let probe = ProbeOptions {
        timeout: opts.probe_timeout,
        ..ProbeOptions::default()
    };
    kiti_registry::probe(&url, ca.cert_pem().as_bytes(), &creds, &probe).await?;

    Ok(RegistryReport {
        backend: "zot".into(),
        url,
        username: creds.username,
        password_file: password_file(generated, pw_file, reg.password.is_none()),
        container: Some(name),
        action: Some(describe(&outcome)),
    })
}

/// What a registry is started with, up to date on disk.
struct RegistryFiles {
    leaf: kiti_pki::Leaf,
    creds: Credentials,
    pw_file: PathBuf,
    generated: bool,
    started: StartedWith,
}

fn zot_layout(ws: &Workspace, pki: &Pki) -> Result<ZotLayout, Day0Error> {
    Ok(ZotLayout {
        config_dir: ws.state_dir().join("registry/config"),
        tls_dir: pki.bundle_dir("registry")?,
        data_dir: ws.state_dir().join("registry/data"),
    })
}

/// Write zot's certificate, configuration and htpasswd: it reads them at
/// start only.
fn zot_files(
    loaded: &LoadedKit,
    ws: &Workspace,
    pki: &Pki,
    ca: &kiti_pki::Ca,
    host: IpAddr,
) -> Result<RegistryFiles, Day0Error> {
    let layout = zot_layout(ws, pki)?;
    let cfg_path = layout.config_dir.join("config.json");
    let htpasswd = layout.config_dir.join("htpasswd");
    let started = StartedWith::open(
        &ws.state_dir().join("registry"),
        vec![
            layout.tls_dir.join(kiti_pki::TLS_CERT),
            cfg_path.clone(),
            htpasswd.clone(),
        ],
    )?;
    let leaf = registry_leaf(loaded, pki, ca, host)?;
    let (creds, pw_file, generated) = registry_credentials(loaded, ws)?;
    for dir in [&layout.config_dir, &layout.data_dir] {
        ensure_dir(dir, MODE_DIR_PRIVATE).map_err(io(dir))?;
    }
    let cfg = serde_json::to_vec_pretty(&kiti_registry::zot_config()).expect("config serializes");
    write_if_changed(&cfg_path, &cfg, MODE_SECRET)?;
    if !htpasswd_matches(&htpasswd, &creds) {
        let line = kiti_registry::htpasswd_line(&creds)?;
        write_atomic(&htpasswd, line.as_bytes(), MODE_SECRET).map_err(io(&htpasswd))?;
    }
    Ok(RegistryFiles {
        leaf,
        creds,
        pw_file,
        generated,
        started,
    })
}

/// The registry certificate, valid for every name nodes or the host may use.
fn registry_leaf(
    loaded: &LoadedKit,
    pki: &Pki,
    ca: &kiti_pki::Ca,
    host: IpAddr,
) -> Result<kiti_pki::Leaf, Day0Error> {
    if let Some(leaf) = crate::pki::kit_registry_leaf(loaded, pki, ca, host)? {
        return Ok(leaf);
    }
    let kit = &loaded.kit;
    let mut leaf_opts = LeafOptions::new("kiti registry", Usage::ServerAuth)
        .ip(host)
        .ip(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .ip(IpAddr::V6(Ipv6Addr::LOCALHOST))
        .dns("localhost");
    leaf_opts.organization = Some(kit.metadata.name.clone());
    let leaf = pki.ensure_leaf(ca, "registry", &leaf_opts)?;
    if let LeafStatus::Issued(why) = leaf.status() {
        tracing::info!(reason = %why, "issued registry certificate");
    }
    Ok(leaf)
}

/// Registry login: the kit's password, or the generated one; also returns
/// the store path and whether it was generated now.
pub(crate) fn registry_credentials(
    loaded: &LoadedKit,
    ws: &Workspace,
) -> Result<(Credentials, PathBuf, bool), Day0Error> {
    let reg = &loaded.kit.spec.registry;
    let pw_file = password_store(ws);
    let (password, generated) = kiti_registry::load_or_generate_password(
        reg.password.as_ref(),
        &loaded.base_dir,
        &pw_file,
    )?;
    let creds = Credentials {
        username: reg.username.clone(),
        password,
    };
    Ok((creds, pw_file, generated))
}

/// Where the generated registry password is stored.
pub(crate) fn password_store(ws: &Workspace) -> PathBuf {
    secrets_dir(ws).join("registry-password")
}

fn password_file(generated: bool, pw_file: PathBuf, kiti_managed: bool) -> Option<PathBuf> {
    (generated || pw_file.exists())
        .then_some(pw_file)
        .filter(|_| kiti_managed)
}

/// Harbor's first start runs database migrations; never wait less.
const HARBOR_MIN_PROBE_TIMEOUT: Duration = Duration::from_mins(5);

/// The Harbor Compose project of `ws` (whether or not it was set up).
pub fn harbor_for(ws: &Workspace) -> Harbor {
    Harbor::new(
        HarborLayout::new(ws.state_dir().join("registry/harbor")),
        &ws.id(),
    )
}

/// Write Harbor's certificate and configuration.
fn harbor_files(
    loaded: &LoadedKit,
    ws: &Workspace,
    pki: &Pki,
    ca: &kiti_pki::Ca,
    host: IpAddr,
    harbor: &Harbor,
) -> Result<RegistryFiles, Day0Error> {
    let reg = &loaded.kit.spec.registry;
    let layout = harbor.layout();
    // `prepare` copies the certificate, so a new one needs a new prepare.
    let started = StartedWith::open(
        layout.root(),
        vec![
            pki.bundle_dir("registry")?.join(kiti_pki::TLS_CERT),
            layout.config_file(),
            layout.override_file(),
        ],
    )?;
    let leaf = registry_leaf(loaded, pki, ca, host)?;
    let (creds, pw_file, generated) = registry_credentials(loaded, ws)?;
    // Harbor takes the password on its first start only.
    if !layout.was_prepared() {
        kiti_registry::check_harbor_password(&creds.password)?;
    }
    let db_store = secrets_dir(ws).join("harbor-db-password");
    let (db_password, _) =
        kiti_registry::load_or_generate_password(None, &loaded.base_dir, &db_store)?;

    for dir in [layout.root().to_owned(), layout.compose_dir()] {
        ensure_dir(&dir, MODE_DIR_PRIVATE).map_err(io(&dir))?;
    }
    // Harbor's containers take these over (other uids): create, never chmod.
    for dir in [
        layout.generated_config_dir(),
        layout.data_dir(),
        layout.log_dir(),
    ] {
        if !dir.exists() {
            ensure_dir(&dir, MODE_DIR_PRIVATE).map_err(io(&dir))?;
        }
    }
    let settings = HarborSettings {
        hostname: kiti_registry::harbor_hostname(host),
        port: reg.port,
        tls_cert: leaf.cert_path().to_owned(),
        tls_key: leaf.key_path().to_owned(),
        admin_password: creds.password.clone(),
        db_password,
        trivy: reg.trivy,
    };
    let cfg = kiti_registry::harbor_config(layout, &settings)?;
    write_if_changed(&layout.config_file(), cfg.as_bytes(), MODE_SECRET)?;
    let ovr = kiti_registry::harbor_compose_override(harbor.project(), host, reg.port, reg.trivy);
    write_if_changed(&layout.override_file(), ovr.as_bytes(), MODE_PUBLIC)?;
    Ok(RegistryFiles {
        leaf,
        creds,
        pw_file,
        generated,
        started,
    })
}

async fn local_harbor(
    loaded: &LoadedKit,
    ws: &Workspace,
    pki: &Pki,
    ca: &kiti_pki::Ca,
    host: IpAddr,
    opts: &InitOptions,
) -> Result<RegistryReport, Day0Error> {
    let kit = &loaded.kit;
    let reg = &kit.spec.registry;

    // Harbor is a Compose project: Docker and `docker compose` only.
    if kit.spec.host.container_runtime == ContainerRuntime::Podman {
        return Err(RegistryError::HarborRuntime {
            found: "podman".into(),
        }
        .into());
    }
    let runtime = Runtime::connect(runtime_pref(kit)).await?;
    if runtime.kind() != RuntimeKind::Docker {
        return Err(RegistryError::HarborRuntime {
            found: runtime.kind().to_string(),
        }
        .into());
    }
    let harbor = harbor_for(ws).with_trivy(reg.trivy);
    let compose = harbor.check_compose().await?;
    tracing::info!(docker = runtime.version(), compose = %compose, "container runtime");

    let RegistryFiles {
        leaf,
        creds,
        pw_file,
        generated,
        started,
    } = harbor_files(loaded, ws, pki, ca, host, &harbor)?;
    let layout = harbor.layout();
    let prepared = layout.compose_file().exists();

    let url = format!("https://{}", socket(host, reg.port));
    let ca_pem = ca.cert_pem().as_bytes();
    let quick = ProbeOptions {
        timeout: Duration::from_secs(10),
        ..ProbeOptions::default()
    };
    let restart = started.restart_needed()?;
    let mut action = None;
    if prepared && restart.is_none() {
        if !harbor.running().await? {
            harbor.up(opts.pull, false).await?;
            action = Some("started");
        } else if kiti_registry::probe(&url, ca_pem, &creds, &quick)
            .await
            .is_ok()
        {
            action = Some("unchanged");
        }
    }
    let action = if let Some(a) = action {
        a
    } else {
        let tls_dir = leaf
            .cert_path()
            .parent()
            .expect("certificate has a directory");
        let owner = owner(&ws.state_dir())?;
        let applied = async {
            harbor.prepare(tls_dir, &owner, opts.pull).await?;
            harbor.up(opts.pull, true).await
        }
        .await;
        if let Err(e) = applied {
            // Force a fresh `prepare` next time.
            let _ = std::fs::remove_file(layout.compose_file());
            return Err(e.into());
        }
        if let Some(digests) = restart {
            started.save(&digests)?;
        }
        if prepared {
            "recreated (configuration changed)"
        } else {
            "created"
        }
    };

    let probe = ProbeOptions {
        timeout: opts.probe_timeout.max(HARBOR_MIN_PROBE_TIMEOUT),
        ..ProbeOptions::default()
    };
    kiti_registry::probe(&url, ca_pem, &creds, &probe).await?;
    harbor.wait_ready(probe.timeout).await?;

    Ok(RegistryReport {
        backend: "harbor".into(),
        url,
        username: creds.username,
        password_file: password_file(generated, pw_file, reg.password.is_none()),
        container: Some(harbor.project().to_owned()),
        action: Some(action.into()),
    })
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeinitReport {
    pub removed_containers: Vec<String>,
    pub purged: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DeinitOptions {
    /// Also delete the workspace state directory.
    pub purge: bool,
    /// Purge even while a cluster, a management cluster or provisioned
    /// nodes are recorded (their kubeconfigs and secrets are lost).
    pub force: bool,
}

/// Stop and remove every container this workspace started (including the
/// Harbor Compose project); with `purge`, also delete the workspace state
/// directory (PKI, registry data, state). A purge is refused while
/// [`remaining_state`] finds anything.
pub async fn deinit(loaded: &LoadedKit, purge: bool) -> Result<DeinitReport, Day0Error> {
    deinit_with(
        loaded,
        &DeinitOptions {
            purge,
            force: false,
        },
    )
    .await
}

/// What the workspace still records outside the Day-0 host: each entry
/// names it and the command that removes it. Purging loses access to them.
pub fn remaining_state(ws: &Workspace) -> Vec<String> {
    let run = ws.run_dir();
    let mut out = Vec::new();
    if run.join("capi").exists() {
        out.push("a Cluster API management cluster (`kiti cluster remove`)".to_owned());
    }
    // Generated when a build begins, deleted by `cluster remove`: without a
    // kubeconfig they are all that is left of a half-built cluster.
    let join_secrets = ["rke2-token", "kubeadm-token", "kubeadm-certificate-key"]
        .iter()
        .any(|f| secrets_dir(ws).join(f).exists());
    if run.join("kubeconfig").exists() || run.join("kind").exists() || join_secrets {
        out.push("a cluster (`kiti cluster remove`)".to_owned());
    }
    let mut nodes: Vec<String> = std::fs::read_dir(ws.state_dir().join("os"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("provisioned.json").exists())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    nodes.sort();
    if !nodes.is_empty() {
        out.push(format!(
            "provisioned nodes {} (`kiti os deprovision`)",
            nodes.join(", ")
        ));
    }
    out
}

/// [`deinit`] with options.
pub async fn deinit_with(
    loaded: &LoadedKit,
    opts: &DeinitOptions,
) -> Result<DeinitReport, Day0Error> {
    let purge = opts.purge;
    let ws = Workspace::new(&loaded.base_dir);
    if purge && !opts.force {
        let remaining = remaining_state(&ws);
        if !remaining.is_empty() {
            return Err(Day0Error::StateRemains(remaining.join("; ")));
        }
    }
    let mut report = DeinitReport::default();
    let runtime = Runtime::connect(runtime_pref(&loaded.kit)).await?;
    let harbor = harbor_for(&ws);
    let harbor_present = harbor.layout().root().exists();
    if harbor_present {
        report.removed_containers.extend(harbor.down().await?);
    }
    for c in runtime.list_managed(&ws.id()).await? {
        runtime.stop(&c.name, Duration::from_secs(10)).await?;
        runtime.remove(&c.name, true).await?;
        report.removed_containers.push(c.name);
    }
    // The provisioning address, if Ironic put it on the interface.
    crate::netaddr::remove_added_address(&ws).await?;
    if purge {
        if harbor_present {
            // Harbor's files belong to other uids; remove them from a container.
            harbor.purge().await?;
        }
        let dir = ws.state_dir();
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => report.purged = Some(dir),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io(&dir)(e)),
        }
    }
    Ok(report)
}

fn describe(o: &EnsureOutcome) -> String {
    match o {
        EnsureOutcome::Created => "created".into(),
        EnsureOutcome::Unchanged => "unchanged".into(),
        EnsureOutcome::Started => "started".into(),
        EnsureOutcome::Recreated(kiti_container::RecreateReason::ImageChanged { .. }) => {
            "recreated (image changed)".into()
        }
        EnsureOutcome::Recreated(_) => "recreated (configuration changed)".into(),
    }
}

/// Where the local registry of `ws` keeps its blobs (`None` for an
/// external registry).
pub fn registry_data_dir(ws: &Workspace, backend: RegistryBackend) -> Option<PathBuf> {
    match backend {
        RegistryBackend::Zot => Some(ws.state_dir().join("registry/data")),
        RegistryBackend::Harbor => Some(harbor_for(ws).layout().data_dir()),
        RegistryBackend::External => None,
    }
}

/// Directory of the local registry of `ws` (`None` for an external one).
pub fn registry_service_dir(ws: &Workspace, backend: RegistryBackend) -> Option<PathBuf> {
    match backend {
        RegistryBackend::Zot => Some(ws.state_dir().join("registry")),
        RegistryBackend::Harbor => Some(harbor_for(ws).layout().root().to_owned()),
        RegistryBackend::External => None,
    }
}

fn secrets_dir(ws: &Workspace) -> PathBuf {
    ws.state_dir().join("secrets")
}

/// Name of the zot registry container `init` runs for `ws`.
pub fn registry_container_name(ws: &Workspace) -> String {
    format!("kiti-registry-{}", ws.id())
}

fn runtime_pref(kit: &Kit) -> RuntimePreference {
    match kit.spec.host.container_runtime {
        ContainerRuntime::Auto => RuntimePreference::Auto,
        ContainerRuntime::Docker => RuntimePreference::Docker,
        ContainerRuntime::Podman => RuntimePreference::Podman,
    }
}

fn socket(ip: IpAddr, port: u16) -> String {
    match ip {
        IpAddr::V4(v4) => format!("{v4}:{port}"),
        IpAddr::V6(v6) => format!("[{v6}]:{port}"),
    }
}

/// `uid:gid` owning `dir`, so the container user can read 0600 files there.
#[cfg(unix)]
fn owner(dir: &Path) -> Result<String, Day0Error> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(dir).map_err(io(dir))?;
    Ok(format!("{}:{}", m.uid(), m.gid()))
}

#[cfg(not(unix))]
fn owner(_dir: &Path) -> Result<String, Day0Error> {
    Ok("0:0".into())
}

/// Write `data` unless `path` already holds exactly it.
fn write_if_changed(path: &Path, data: &[u8], mode: u32) -> Result<(), Day0Error> {
    if std::fs::read(path).is_ok_and(|old| old == data) {
        return Ok(());
    }
    write_atomic(path, data, mode).map_err(io(path))
}

/// True if `path` already holds a line for `creds` that verifies, so the
/// file (and its salt) stays unchanged across runs.
fn htpasswd_matches(path: &Path, creds: &Credentials) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let mut lines = text.lines();
    let ok = lines
        .next()
        .and_then(|l| l.split_once(':'))
        .is_some_and(|(user, hash)| {
            user == creds.username
                && bcrypt::verify(creds.password.expose_secret(), hash).unwrap_or(false)
        });
    ok && lines.next().is_none()
}

#[cfg(test)]
mod deinit_tests {
    use super::*;

    #[test]
    fn a_half_built_cluster_is_reported() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::new(d.path());
        let secrets = secrets_dir(&ws);
        std::fs::create_dir_all(&secrets).unwrap();
        // What `init` alone leaves can be purged.
        for f in ["registry-password", "harbor-db-password"] {
            std::fs::write(secrets.join(f), "x").unwrap();
        }
        assert!(remaining_state(&ws).is_empty());
        for f in ["rke2-token", "kubeadm-token", "kubeadm-certificate-key"] {
            std::fs::write(secrets.join(f), "x").unwrap();
            assert_eq!(
                remaining_state(&ws),
                ["a cluster (`kiti cluster remove`)"],
                "{f}"
            );
            std::fs::remove_file(secrets.join(f)).unwrap();
        }
    }

    #[tokio::test]
    async fn purge_refuses_while_state_remains() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::new(d.path());
        assert!(remaining_state(&ws).is_empty());
        std::fs::create_dir_all(ws.run_dir().join("capi")).unwrap();
        std::fs::write(ws.run_dir().join("kubeconfig"), "x").unwrap();
        let os = ws.state_dir().join("os/n2");
        std::fs::create_dir_all(&os).unwrap();
        std::fs::write(os.join("provisioned.json"), "{}").unwrap();
        std::fs::create_dir_all(ws.state_dir().join("os/n1")).unwrap();
        let r = remaining_state(&ws);
        assert_eq!(r.len(), 3, "{r:?}");
        assert!(r[2].contains("n2") && !r[2].contains("n1"), "{r:?}");

        let kit: Kit = serde_json::from_value(serde_json::json!({
            "apiVersion": "kiti.dev/v1alpha1", "kind": "Kit", "metadata": {"name": "t"},
            "spec": {"cluster": {"provider": "kind"}}
        }))
        .unwrap();
        let loaded = LoadedKit {
            kit,
            base_dir: d.path().to_owned(),
            sources: Vec::new(),
        };
        // Refused before any container runtime is contacted.
        let e = deinit(&loaded, true).await.unwrap_err();
        assert!(matches!(e, Day0Error::StateRemains(_)), "{e:?}");
        assert!(ws.state_dir().exists());
    }
}

#[cfg(test)]
mod restart_tests {
    use super::*;

    /// Harbor would start with another password; one that runs has its own.
    #[test]
    fn a_password_harbor_cannot_take_is_refused_before_its_first_start() {
        let d = tempfile::tempdir().unwrap();
        let kit = |password: Option<&str>| {
            let mut registry = serde_json::json!({"backend": "harbor"});
            if let Some(p) = password {
                registry["password"] = serde_json::json!({"value": p});
            }
            LoadedKit {
                kit: serde_json::from_value(serde_json::json!({
                    "apiVersion": "kiti.dev/v1alpha1", "kind": "Kit", "metadata": {"name": "t"},
                    "spec": {"cluster": {"provider": "kind"}, "registry": registry}
                }))
                .unwrap(),
                base_dir: d.path().to_owned(),
                sources: Vec::new(),
            }
        };
        let ws = Workspace::new(d.path());
        ensure_dir(&secrets_dir(&ws), MODE_DIR_PRIVATE).unwrap();
        let pki = Pki::for_workspace(&ws);
        let ca = pki.ensure_ca(&kiti_pki::CaOptions::default()).unwrap();
        let host = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let harbor = harbor_for(&ws);
        let run = |loaded: &LoadedKit| harbor_files(loaded, &ws, &pki, &ca, host, &harbor);

        let bad = kit(Some("hunter$2"));
        let e = run(&bad).err().unwrap();
        assert!(matches!(
            e,
            Day0Error::Registry(RegistryError::HarborPassword)
        ));
        let report = format!("{:?}", miette::Report::new(e));
        assert!(!report.contains("hunter"), "{report}");
        assert!(!harbor.layout().config_file().exists());

        run(&kit(None)).unwrap();
        run(&kit(Some("hunter#2"))).unwrap();
        assert!(run(&bad).is_err());
        std::fs::create_dir_all(harbor.layout().data_dir().join("database")).unwrap();
        run(&bad).unwrap();
    }

    /// Files as an older kiti left them, then written by runs of this one
    /// that end before the restart.
    #[test]
    fn a_restart_is_needed_for_new_files_only() {
        for backend in ["zot", "harbor"] {
            let d = tempfile::tempdir().unwrap();
            let kit: Kit = serde_json::from_value(serde_json::json!({
                "apiVersion": "kiti.dev/v1alpha1", "kind": "Kit", "metadata": {"name": "t"},
                "spec": {"cluster": {"provider": "kind"}, "registry": {"backend": backend}}
            }))
            .unwrap();
            let loaded = LoadedKit {
                kit,
                base_dir: d.path().to_owned(),
                sources: Vec::new(),
            };
            let ws = Workspace::new(d.path());
            ensure_dir(&secrets_dir(&ws), MODE_DIR_PRIVATE).unwrap();
            let pki = Pki::for_workspace(&ws);
            let ca = pki.ensure_ca(&kiti_pki::CaOptions::default()).unwrap();
            let host = IpAddr::V4(Ipv4Addr::LOCALHOST);
            let run = || {
                if backend == "zot" {
                    zot_files(&loaded, &ws, &pki, &ca, host).unwrap()
                } else {
                    harbor_files(&loaded, &ws, &pki, &ca, host, &harbor_for(&ws)).unwrap()
                }
                .started
            };
            let forget = || {
                let dir = registry_service_dir(&ws, loaded.kit.spec.registry.backend).unwrap();
                std::fs::remove_file(dir.join("started-with")).unwrap();
            };
            assert!(run().restart_needed().unwrap().is_some(), "{backend}: new");

            // No record, unchanged files.
            forget();
            assert!(run().restart_needed().unwrap().is_none(), "{backend}");
            assert!(run().restart_needed().unwrap().is_none(), "{backend}");

            // No record, a new certificate, interrupted twice.
            forget();
            pki.rotate_leaves().unwrap();
            for _ in 0..2 {
                assert!(run().restart_needed().unwrap().is_some(), "{backend}");
            }
            let started = run();
            let digests = started.restart_needed().unwrap().unwrap();
            started.save(&digests).unwrap();
            assert!(run().restart_needed().unwrap().is_none(), "{backend}");
        }
    }
}

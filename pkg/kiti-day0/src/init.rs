// SPDX-License-Identifier: Apache-2.0
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use kiti_api::v1alpha1::{ContainerRuntime, Kit, RegistryBackend};
use kiti_config::LoadedKit;
use kiti_container::{EnsureOutcome, PullPolicy, Runtime, RuntimePreference};
use kiti_core::Workspace;
use kiti_core::fs::{MODE_DIR_PRIVATE, MODE_SECRET, ensure_dir, write_atomic};
use kiti_pki::{CaOptions, LeafOptions, LeafStatus, Pki, Usage};
use kiti_registry::{Credentials, ProbeOptions, ZotLayout};
use secrecy::ExposeSecret;
use serde::Serialize;

use crate::error::io;
use crate::{Day0Error, Day0State};

#[derive(Clone, Debug)]
pub struct InitOptions {
    pub pull: PullPolicy,
    pub probe_timeout: Duration,
}

impl Default for InitOptions {
    fn default() -> Self {
        Self {
            pull: PullPolicy::IfNotPresent,
            probe_timeout: Duration::from_secs(60),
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
    let ca = pki.ensure_ca(&CaOptions {
        organization: Some(kit.metadata.name.clone()),
        ..CaOptions::default()
    })?;
    let registry = match kit.spec.registry.backend {
        RegistryBackend::Zot => local_zot(loaded, &ws, &pki, &ca, host, opts).await?,
        RegistryBackend::Harbor => return Err(Day0Error::Unsupported("harbor")),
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

    // Certificate valid for every name nodes or the host may use.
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

    // Credentials and htpasswd.
    let pw_file = secrets_dir(ws).join("registry-password");
    let (password, generated) = kiti_registry::load_or_generate_password(
        reg.password.as_ref(),
        &loaded.base_dir,
        &pw_file,
    )?;
    let creds = Credentials {
        username: reg.username.clone(),
        password,
    };

    let layout = ZotLayout {
        config_dir: ws.state_dir().join("registry/config"),
        tls_dir: pki.bundle_dir("registry")?,
        data_dir: ws.state_dir().join("registry/data"),
    };
    for dir in [&layout.config_dir, &layout.data_dir] {
        ensure_dir(dir, MODE_DIR_PRIVATE).map_err(io(dir))?;
    }
    let cfg_path = layout.config_dir.join("config.json");
    let cfg = serde_json::to_vec_pretty(&kiti_registry::zot_config()).expect("config serializes");
    write_if_changed(&cfg_path, &cfg, MODE_SECRET)?;
    let htpasswd = layout.config_dir.join("htpasswd");
    if !htpasswd_matches(&htpasswd, &creds) {
        let line = kiti_registry::htpasswd_line(&creds)?;
        write_atomic(&htpasswd, line.as_bytes(), MODE_SECRET).map_err(io(&htpasswd))?;
    }

    // Container.
    let runtime = Runtime::connect(runtime_pref(kit)).await?;
    tracing::info!(kind = ?runtime.kind(), version = runtime.version(), "container runtime");
    let name = container_name(ws);
    let spec = kiti_registry::zot_container(
        &name,
        &ws.id(),
        &layout,
        host,
        reg.port,
        &owner(&ws.state_dir())?,
    );
    runtime
        .ensure_image(kiti_registry::ZOT_IMAGE, opts.pull, None)
        .await?;
    let mut outcome = runtime.ensure_running(&spec).await?;
    if matches!(leaf.status(), LeafStatus::Issued(_)) && matches!(outcome, EnsureOutcome::Unchanged)
    {
        // Same container, new certificate on disk: restart to load it.
        runtime.stop(&name, Duration::from_secs(10)).await?;
        outcome = runtime.ensure_running(&spec).await?;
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
        password_file: (generated || pw_file.exists())
            .then_some(pw_file)
            .filter(|_| reg.password.is_none()),
        container: Some(name),
        action: Some(describe(&outcome)),
    })
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeinitReport {
    pub removed_containers: Vec<String>,
    pub purged: Option<PathBuf>,
}

/// Stop and remove every container this workspace started; with `purge`,
/// also delete the workspace state directory (PKI, registry data, state).
pub async fn deinit(loaded: &LoadedKit, purge: bool) -> Result<DeinitReport, Day0Error> {
    let ws = Workspace::new(&loaded.base_dir);
    let mut report = DeinitReport::default();
    let runtime = Runtime::connect(runtime_pref(&loaded.kit)).await?;
    for c in runtime.list_managed(&ws.id()).await? {
        runtime.stop(&c.name, Duration::from_secs(10)).await?;
        runtime.remove(&c.name, true).await?;
        report.removed_containers.push(c.name);
    }
    if purge {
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

fn secrets_dir(ws: &Workspace) -> PathBuf {
    ws.state_dir().join("secrets")
}

fn container_name(ws: &Workspace) -> String {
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

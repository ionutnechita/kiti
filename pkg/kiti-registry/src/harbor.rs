// SPDX-License-Identifier: Apache-2.0
//! The local Harbor registry, run as a Docker Compose project.
//!
//! kiti writes `harbor.yml` itself, runs Harbor's pinned `prepare` image to
//! render the Compose project from it, and adds an override file that pins
//! every image by digest, gives each container a per-workspace name, binds
//! the HTTPS port to the Day-0 host address only and publishes nothing else.

use std::fmt::{self, Write as _};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kiti_container::PullPolicy;
use kiti_exec::{Cmd, ExecError, Local, Transport};
use secrecy::{ExposeSecret, SecretString};
use serde_json::json;
use serde_norway::value::{Tag, TaggedValue};
use serde_norway::{Mapping, Value};

use crate::RegistryError;

/// Harbor release kiti deploys.
pub const HARBOR_VERSION: &str = "v2.16.0";

/// Harbor's built-in administrator; the only user that exists after install.
pub const HARBOR_ADMIN_USER: &str = "admin";

/// Harbor's `prepare` image (multi-arch index digest). Also used for the
/// short-lived helper containers that fix and remove root-owned files.
pub const HARBOR_PREPARE_IMAGE: &str = "docker.io/goharbor/prepare:v2.16.0@sha256:c21cd339f1dd5ac60c6d91f397675660f634726c0bf8cab5d3a1d4f1da124b28";

/// Port Harbor's proxy serves HTTPS on inside its container.
pub const HARBOR_HTTPS_PORT: u16 = 8443;

/// Oldest Docker Compose that understands the `!override` / `!reset` tags.
const MIN_COMPOSE: (u64, u64) = (2, 24);

/// Compose services of the rendered project: (service, repository, index digest).
const SERVICES: [(&str, &str, &str); 9] = [
    (
        "log",
        "harbor-log",
        "02effe0dc73aedee526af3722fac1866872c22dcce60a6d279d035e49b712317",
    ),
    (
        "registry",
        "registry-photon",
        "e345b0283d520a567c2fdaf91497d8928e0453f2880c14541e13330e6ba16c9a",
    ),
    (
        "registryctl",
        "harbor-registryctl",
        "6763c946ced0434b3c98f051003a25ed38724c8187a46a3917e1ded6826d3c12",
    ),
    (
        "postgresql",
        "harbor-db",
        "051b774efcad4e169f6c225906a592756d30f32e01dc0ced34e03df186162e6b",
    ),
    (
        "core",
        "harbor-core",
        "0cf4b2269955cb88b0617518573426383705cc9ed54af2801a0a26afc95a3a71",
    ),
    (
        "portal",
        "harbor-portal",
        "58f6b3f0e2a1ba17c1305e76a817421647fba10671030b8b5aa1cf7819d5eecd",
    ),
    (
        "jobservice",
        "harbor-jobservice",
        "72f2ea2daf9f4279be54775090d2dcb6834e111ac635df8f6a88d13536785f60",
    ),
    (
        "redis",
        "valkey-photon",
        "33fcd8ecfc10d44c9037f4398adf9f79cee22c6053f03e71abac227037f2f4a5",
    ),
    (
        "proxy",
        "nginx-photon",
        "fab6398dc28d952572f3dcc3feceec69a7e6c9d8282bee8a0f27302d7127d289",
    ),
];

/// The Trivy scanner adapter, added with [`Harbor::with_trivy`].
const TRIVY: (&str, &str, &str) = (
    "trivy-adapter",
    "trivy-adapter-photon",
    "b074ef1da4e69bb1d5bb489db36dabea96c57fdac71e689078e9589847f869ae",
);

/// One of Trivy's databases: an OCI artifact with one gzipped tar layer,
/// unpacked into a directory of the scanner's cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrivyDb {
    /// Built-in pin (the tag Trivy itself pulls, at a fixed digest).
    pub reference: &'static str,
    /// Media type of the database layer.
    pub layer: &'static str,
    /// Directory below the cache (`db`, `java-db`), as Trivy expects it.
    pub dir: &'static str,
}

/// The vulnerability database.
pub const TRIVY_DB: TrivyDb = TrivyDb {
    reference: "ghcr.io/aquasecurity/trivy-db:2@sha256:eafe16021e90bec498d373681cb42989db184d23bb6c4390a484e0832575dcea",
    layer: "application/vnd.aquasec.trivy.db.layer.v1.tar+gzip",
    dir: "db",
};

/// The Java index (needed to scan images with `.jar` files).
pub const TRIVY_JAVA_DB: TrivyDb = TrivyDb {
    reference: "ghcr.io/aquasecurity/trivy-java-db:1@sha256:fe3d1c62e6c6b6d099dabd7377f25cfc710558175cac459d6e5fe9aaf64824e9",
    layer: "application/vnd.aquasec.trivy.javadb.layer.v1.tar+gzip",
    dir: "java-db",
};

/// User the Trivy adapter runs as (`scanner`), owner of its cache.
const TRIVY_UID: &str = "10000:10000";

/// The Compose services of a project with or without Trivy.
fn project_services(trivy: bool) -> Vec<(&'static str, &'static str, &'static str)> {
    let mut v = SERVICES.to_vec();
    if trivy {
        v.push(TRIVY);
    }
    v
}

const TIMEOUT_SHORT: Duration = Duration::from_mins(1);
const TIMEOUT_PREPARE: Duration = Duration::from_mins(10);
const TIMEOUT_UP: Duration = Duration::from_mins(30);
const TIMEOUT_DOWN: Duration = Duration::from_mins(5);

/// Files and directories of one Harbor instance, all below `root`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarborLayout {
    root: PathBuf,
}

impl HarborLayout {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `harbor.yml` written by kiti (0600: holds the passwords).
    pub fn config_file(&self) -> PathBuf {
        self.root.join("harbor.yml")
    }

    /// Compose override written by kiti.
    pub fn override_file(&self) -> PathBuf {
        self.root.join("compose.override.yml")
    }

    /// Output of `prepare`: `docker-compose.yml` and `common/config/`.
    pub fn compose_dir(&self) -> PathBuf {
        self.root.join("compose")
    }

    pub fn compose_file(&self) -> PathBuf {
        self.compose_dir().join("docker-compose.yml")
    }

    /// Per-service configuration rendered by `prepare`.
    pub fn generated_config_dir(&self) -> PathBuf {
        self.compose_dir().join("common").join("config")
    }

    /// Harbor's `data_volume` (database, blobs, internal secrets).
    pub fn data_dir(&self) -> PathBuf {
        self.root.join("data")
    }

    /// Whether Harbor was set up here before: `prepare` creates its
    /// database directory. Also when that cannot be told, as the directory
    /// belongs to another user.
    pub fn was_prepared(&self) -> bool {
        !matches!(self.data_dir().join("database").try_exists(), Ok(false))
    }

    /// Harbor's local log location.
    pub fn log_dir(&self) -> PathBuf {
        self.root.join("logs")
    }
}

/// Inputs of `harbor.yml`.
#[derive(Clone)]
pub struct HarborSettings {
    /// Name clients use (see [`harbor_hostname`]).
    pub hostname: String,
    /// HTTPS port published on the Day-0 host.
    pub port: u16,
    pub tls_cert: PathBuf,
    pub tls_key: PathBuf,
    /// Initial password of [`HARBOR_ADMIN_USER`].
    pub admin_password: SecretString,
    /// Password of Harbor's internal database.
    pub db_password: SecretString,
    /// Vulnerability scanning with Trivy (its `harbor.yml` section; the
    /// adapter needs [`Harbor::with_trivy`]).
    pub trivy: bool,
}

impl fmt::Debug for HarborSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HarborSettings")
            .field("hostname", &self.hostname)
            .field("port", &self.port)
            .field("tls_cert", &self.tls_cert)
            .field("tls_key", &self.tls_key)
            .field("trivy", &self.trivy)
            .finish_non_exhaustive()
    }
}

/// Harbor's `hostname` for a host address. Harbor refuses `127.0.0.1`, so
/// loopback addresses become `localhost` (also in the registry certificate).
pub fn harbor_hostname(ip: IpAddr) -> String {
    match ip {
        ip if ip.is_loopback() => "localhost".into(),
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => format!("[{v6}]"),
    }
}

/// `harbor.yml` for `layout`. **Contains secrets**: write it with mode 0600.
///
/// Harbor's HTTP listener is required by its configuration but only
/// redirects to HTTPS; [`harbor_compose_override`] does not publish it.
pub fn harbor_config(layout: &HarborLayout, s: &HarborSettings) -> Result<String, RegistryError> {
    let mut doc = json!({
        "hostname": s.hostname,
        "http": { "port": 80 },
        "https": {
            "port": s.port,
            "certificate": utf8(&s.tls_cert)?,
            "private_key": utf8(&s.tls_key)?,
        },
        "database": {
            "password": s.db_password.expose_secret(),
            "max_idle_conns": 100,
            "max_open_conns": 900,
            "conn_max_lifetime": "5m",
            "conn_max_idle_time": 0,
        },
        "data_volume": utf8(&layout.data_dir())?,
        "jobservice": {
            "max_job_workers": 10,
            "max_job_duration_hours": 24,
            "job_loggers": ["STD_OUTPUT"],
            "logger_sweeper_duration": 1,
        },
        "notification": {
            "webhook_job_max_retry": 3,
            "webhook_job_http_client_timeout": 3,
        },
        "log": {
            "level": "info",
            "local": {
                "rotate_count": 50,
                "rotate_size": "200M",
                "location": utf8(&layout.log_dir())?,
            },
        },
        "_version": HARBOR_VERSION.trim_start_matches('v'),
        "upload_purging": { "enabled": true, "age": "168h", "interval": "24h", "dryrun": false },
        "cache": { "enabled": false, "expire_hours": 24 },
    });
    if s.trivy {
        // Offline: kiti unpacks the databases into the adapter's cache
        // (`Harbor::unpack_trivy_db`), so Trivy never downloads anything.
        doc["trivy"] = json!({
            "ignore_unfixed": false,
            "skip_update": true,
            "skip_java_db_update": true,
            "offline_scan": true,
            "security_check": "vuln",
            "insecure": false,
            "timeout": "5m0s",
        });
    }
    let mut text = serde_norway::to_string(&doc).expect("harbor.yml serializes");
    // Always quoted (JSON strings are YAML): `prepare` reads YAML 1.1, where
    // a plain `yes` or `1_000` is no string.
    let password = serde_json::to_string(s.admin_password.expose_secret()).expect("a string");
    writeln!(text, "harbor_admin_password: {password}").expect("write to a string");
    Ok(text)
}

/// Compose override for the project `project`: images pinned by digest,
/// container names prefixed with `project`, logs to the `local` driver
/// (instead of a fixed syslog port on the host), and only HTTPS published,
/// on `listen:port`. `trivy`: the project includes the Trivy adapter.
pub fn harbor_compose_override(project: &str, listen: IpAddr, port: u16, trivy: bool) -> String {
    let mut services = Mapping::new();
    for (service, repo, digest) in project_services(trivy) {
        let mut svc = Mapping::new();
        svc.insert(
            "container_name".into(),
            format!("{project}-{service}").into(),
        );
        svc.insert(
            "image".into(),
            format!("docker.io/goharbor/{repo}:{HARBOR_VERSION}@sha256:{digest}").into(),
        );
        svc.insert(
            "logging".into(),
            tagged(
                "override",
                serde_norway::to_value(json!({ "driver": "local" })).expect("value"),
            ),
        );
        match service {
            "log" => {
                svc.insert("ports".into(), tagged("reset", Value::Sequence(Vec::new())));
            }
            "proxy" => {
                let ports = json!([{
                    "target": HARBOR_HTTPS_PORT,
                    "published": port.to_string(),
                    "host_ip": listen.to_string(),
                    "protocol": "tcp",
                }]);
                svc.insert(
                    "ports".into(),
                    tagged("override", serde_norway::to_value(ports).expect("value")),
                );
            }
            _ => {}
        }
        services.insert(service.into(), Value::Mapping(svc));
    }
    let mut root = Mapping::new();
    root.insert("services".into(), Value::Mapping(services));
    serde_norway::to_string(&Value::Mapping(root)).expect("override serializes")
}

/// Refuse an admin password that Harbor would not get as it is. `prepare`
/// writes it unquoted to an env file, where Docker Compose cuts off white
/// space at the ends and what follows ` #`, expands `$` and takes a quote at the start
/// for quoting.
pub fn check_harbor_password(password: &SecretString) -> Result<(), RegistryError> {
    let p = password.expose_secret();
    let changed = |c: char| c.is_control() || c == '$';
    let comment = |(i, _)| p[..i].ends_with(char::is_whitespace);
    let cut = p.trim() != p || p.match_indices('#').any(comment);
    if cut || p.contains(changed) || p.starts_with(['\'', '"']) {
        return Err(RegistryError::HarborPassword);
    }
    Ok(())
}

fn tagged(tag: &str, value: Value) -> Value {
    Value::Tagged(Box::new(TaggedValue {
        tag: Tag::new(tag),
        value,
    }))
}

fn utf8(path: &Path) -> Result<&str, RegistryError> {
    path.to_str().ok_or_else(|| RegistryError::Path {
        path: path.to_owned(),
        reason: "is not valid UTF-8",
    })
}

/// `-v src:dst[:opts]`; refuses sources the `-v` syntax cannot express.
fn volume(src: &Path, dst: &str, opts: &str) -> Result<String, RegistryError> {
    let s = utf8(src)?;
    if s.contains(':') {
        return Err(RegistryError::Path {
            path: src.to_owned(),
            reason: "contains `:` and cannot be bind-mounted",
        });
    }
    Ok(format!("{s}:{dst}:{opts}"))
}

fn pull_flag(p: PullPolicy) -> &'static str {
    match p {
        PullPolicy::IfNotPresent => "missing",
        PullPolicy::Always => "always",
        PullPolicy::Never => "never",
    }
}

fn strings(argv: &[&str]) -> Vec<String> {
    argv.iter().map(|s| (*s).to_owned()).collect()
}

/// Locked-down `docker run --rm` prefix for kiti's helper containers: no
/// network, only the capabilities file ownership work needs.
fn helper_run(pull: PullPolicy) -> Vec<String> {
    strings(&[
        "docker",
        "run",
        "--rm",
        "--pull",
        pull_flag(pull),
        "--network",
        "none",
        "--cap-drop",
        "ALL",
        "--cap-add",
        "CHOWN",
        "--cap-add",
        "DAC_OVERRIDE",
        "--cap-add",
        "FOWNER",
        "--security-opt",
        "no-new-privileges",
    ])
}

/// State of one container of the project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarborContainer {
    pub name: String,
    pub service: String,
    /// `running`, `restarting`, `exited`, …
    pub state: String,
    /// `healthy`, `starting`, `unhealthy`, or empty without a healthcheck.
    pub health: String,
}

impl HarborContainer {
    fn ready(&self) -> bool {
        self.state == "running" && matches!(self.health.as_str(), "" | "healthy")
    }
}

/// One Harbor instance on the local Docker host.
#[derive(Clone, Debug)]
pub struct Harbor {
    layout: HarborLayout,
    project: String,
    local: Local,
    trivy: bool,
}

impl Harbor {
    /// The instance of workspace `workspace_id`, Compose project
    /// `kiti-harbor-<workspace_id>`.
    pub fn new(layout: HarborLayout, workspace_id: &str) -> Self {
        Self {
            layout,
            project: format!("kiti-harbor-{workspace_id}"),
            local: Local::default(),
            trivy: false,
        }
    }

    /// Deploy Harbor with the Trivy vulnerability scanner (`prepare
    /// --with-trivy`, one more service).
    #[must_use]
    pub fn with_trivy(mut self, trivy: bool) -> Self {
        self.trivy = trivy;
        self
    }

    pub fn layout(&self) -> &HarborLayout {
        &self.layout
    }

    pub fn project(&self) -> &str {
        &self.project
    }

    /// `prepare` with only what it needs mounted: `harbor.yml` read-only,
    /// the output and data directories, and the TLS directory read-only at
    /// the path `harbor.yml` names (below `/hostfs`).
    pub fn prepare_argv(
        &self,
        tls_dir: &Path,
        pull: PullPolicy,
    ) -> Result<Vec<String>, RegistryError> {
        let l = &self.layout;
        let hostfs_tls = format!("/hostfs{}", utf8(tls_dir)?);
        let mut argv = helper_run(pull);
        for v in [
            volume(&l.config_file(), "/input/harbor.yml", "ro,z")?,
            volume(&l.data_dir(), "/data", "z")?,
            volume(&l.compose_dir(), "/compose_location", "z")?,
            volume(&l.generated_config_dir(), "/config", "z")?,
            volume(tls_dir, &hostfs_tls, "ro,z")?,
        ] {
            argv.extend(["-v".to_owned(), v]);
        }
        argv.extend(strings(&[HARBOR_PREPARE_IMAGE, "prepare"]));
        if self.trivy {
            argv.push("--with-trivy".into());
        }
        Ok(argv)
    }

    /// Trivy's cache (`/home/scanner/.cache/trivy` in the adapter), created
    /// by `prepare` and owned by the adapter's user.
    pub fn trivy_cache_dir(&self) -> PathBuf {
        self.layout.data_dir().join("trivy-adapter").join("trivy")
    }

    /// Unpack the database layer `layer` (a verified `.tar.gz`) into
    /// `<cache>/<db.dir>` as the adapter's user: no network, no
    /// capabilities, and a container that sees only the layer and the
    /// cache directory.
    pub fn unpack_trivy_db_argv(
        &self,
        layer: &Path,
        db: &TrivyDb,
    ) -> Result<Vec<String>, RegistryError> {
        let mut argv = strings(&[
            "docker",
            "run",
            "--rm",
            "--pull",
            "never",
            "--network",
            "none",
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges",
            "--user",
            TRIVY_UID,
        ]);
        for v in [
            volume(layer, "/in/layer.tar.gz", "ro,z")?,
            volume(&self.trivy_cache_dir(), "/cache", "z")?,
        ] {
            argv.extend(["-v".to_owned(), v]);
        }
        argv.extend(strings(&[
            "--entrypoint",
            "tar",
            HARBOR_PREPARE_IMAGE,
            "-xzof",
            "/in/layer.tar.gz",
            "-C",
            "/cache",
        ]));
        argv.push(format!("--xform=s,^,{}/,", db.dir));
        Ok(argv)
    }

    /// Run [`Harbor::unpack_trivy_db_argv`].
    pub async fn unpack_trivy_db(&self, layer: &Path, db: &TrivyDb) -> Result<(), RegistryError> {
        self.run(self.unpack_trivy_db_argv(layer, db)?, TIMEOUT_PREPARE)
            .await?;
        Ok(())
    }

    /// `prepare` leaves the env files Compose reads root-owned (0640); give
    /// them to `owner` (`uid:gid`, the user running kiti) with mode 0600.
    pub fn own_env_files_argv(&self, owner: &str) -> Result<Vec<String>, RegistryError> {
        let mut argv = helper_run(PullPolicy::Never);
        argv.extend([
            "-v".to_owned(),
            volume(&self.layout.generated_config_dir(), "/config", "z")?,
        ]);
        argv.extend(strings(&[
            "--entrypoint",
            "find",
            HARBOR_PREPARE_IMAGE,
            "/config",
            "-name",
            "env",
            "-type",
            "f",
            "-exec",
            "chown",
            owner,
            "{}",
            "+",
            "-exec",
            "chmod",
            "0600",
            "{}",
            "+",
        ]));
        Ok(argv)
    }

    /// Delete everything below the layout root, including files Harbor's
    /// containers own as other users (database 999, services 10000).
    pub fn purge_argv(&self) -> Result<Vec<String>, RegistryError> {
        let mut argv = helper_run(PullPolicy::IfNotPresent);
        argv.extend(["-v".to_owned(), volume(self.layout.root(), "/purge", "z")?]);
        argv.extend(strings(&[
            "--entrypoint",
            "find",
            HARBOR_PREPARE_IMAGE,
            "/purge",
            "-mindepth",
            "1",
            "-delete",
        ]));
        Ok(argv)
    }

    /// `docker compose -p <project> -f <rendered> -f <override> up -d …`.
    pub fn up_argv(
        &self,
        pull: PullPolicy,
        force_recreate: bool,
    ) -> Result<Vec<String>, RegistryError> {
        let mut argv = self.project_argv();
        for f in [self.layout.compose_file(), self.layout.override_file()] {
            argv.extend(["-f".to_owned(), utf8(&f)?.to_owned()]);
        }
        argv.extend(strings(&[
            "up",
            "-d",
            "--pull",
            pull_flag(pull),
            "--quiet-pull",
            "--remove-orphans",
        ]));
        if force_recreate {
            argv.push("--force-recreate".into());
        }
        Ok(argv)
    }

    /// `docker compose -p <project>`: enough for `ps` and `down`, which find
    /// the containers by project label even when the files are gone.
    fn project_argv(&self) -> Vec<String> {
        strings(&["docker", "compose", "-p", &self.project])
    }

    async fn run(&self, argv: Vec<String>, timeout: Duration) -> Result<String, RegistryError> {
        let cmd = Cmd::new(argv).timeout(timeout);
        Ok(self.local.run(&cmd).await?.stdout_str())
    }

    /// Check that `docker compose` is installed and recent enough; returns
    /// its version.
    pub async fn check_compose(&self) -> Result<String, RegistryError> {
        let cmd = Cmd::new(["docker", "compose", "version", "--short"]).timeout(TIMEOUT_SHORT);
        let out = match self.local.exec(&cmd).await {
            Ok(o) if o.success() => o.stdout_str(),
            Ok(_) | Err(ExecError::Spawn { .. }) => {
                return Err(RegistryError::Compose { found: None });
            }
            Err(e) => return Err(e.into()),
        };
        let version = out.trim().to_owned();
        if compose_supported(&version) {
            Ok(version)
        } else {
            Err(RegistryError::Compose {
                found: Some(version),
            })
        }
    }

    /// Render the Compose project from `harbor.yml` (which must exist).
    pub async fn prepare(
        &self,
        tls_dir: &Path,
        owner: &str,
        pull: PullPolicy,
    ) -> Result<(), RegistryError> {
        self.run(self.prepare_argv(tls_dir, pull)?, TIMEOUT_PREPARE)
            .await?;
        self.run(self.own_env_files_argv(owner)?, TIMEOUT_SHORT)
            .await?;
        Ok(())
    }

    /// Start (or update) the project; pulls images as `pull` allows.
    pub async fn up(&self, pull: PullPolicy, force_recreate: bool) -> Result<(), RegistryError> {
        self.run(self.up_argv(pull, force_recreate)?, TIMEOUT_UP)
            .await?;
        Ok(())
    }

    /// Every container of the project, running or not.
    pub async fn containers(&self) -> Result<Vec<HarborContainer>, RegistryError> {
        let mut argv = self.project_argv();
        argv.extend(strings(&[
            "ps",
            "-a",
            "--format",
            "{{.Name}}\t{{.Service}}\t{{.State}}\t{{.Health}}",
        ]));
        Ok(parse_ps(&self.run(argv, TIMEOUT_SHORT).await?))
    }

    /// True when every Harbor service has a running container.
    pub async fn running(&self) -> Result<bool, RegistryError> {
        let cs = self.containers().await?;
        Ok(project_services(self.trivy)
            .iter()
            .all(|(svc, _, _)| cs.iter().any(|c| c.service == *svc && c.state == "running")))
    }

    /// Wait until every service is running and healthy. Harbor's services
    /// restart until their dependencies are up, so the registry can answer
    /// before the project has settled.
    pub async fn wait_ready(&self, timeout: Duration) -> Result<(), RegistryError> {
        let start = std::time::Instant::now();
        loop {
            let cs = self.containers().await?;
            let pending: Vec<_> = project_services(self.trivy)
                .iter()
                .filter(|(svc, _, _)| !cs.iter().any(|c| c.service == *svc && c.ready()))
                .map(|(svc, _, _)| *svc)
                .collect();
            if pending.is_empty() {
                return Ok(());
            }
            if start.elapsed() >= timeout {
                return Err(RegistryError::HarborNotReady {
                    project: self.project.clone(),
                    waited: timeout,
                    pending: pending.join(", "),
                });
            }
            tracing::debug!(pending = ?pending, "Harbor services not ready");
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    /// Stop and remove the project; returns the removed container names.
    pub async fn down(&self) -> Result<Vec<String>, RegistryError> {
        let names = self
            .containers()
            .await?
            .into_iter()
            .map(|c| c.name)
            .collect();
        let mut argv = self.project_argv();
        argv.extend(strings(&["down", "--remove-orphans", "--timeout", "10"]));
        self.run(argv, TIMEOUT_DOWN).await?;
        Ok(names)
    }

    /// Empty the layout root (see [`Harbor::purge_argv`]); the root itself
    /// stays, owned by the user, for the caller to remove.
    pub async fn purge(&self) -> Result<(), RegistryError> {
        self.run(self.purge_argv()?, TIMEOUT_DOWN).await?;
        Ok(())
    }
}

fn parse_ps(out: &str) -> Vec<HarborContainer> {
    out.lines()
        .filter_map(|l| {
            let mut f = l.split('\t');
            Some(HarborContainer {
                name: f.next()?.trim().to_owned(),
                service: f.next()?.trim().to_owned(),
                state: f.next()?.trim().to_owned(),
                health: f.next().unwrap_or_default().trim().to_owned(),
            })
        })
        .filter(|c| !c.name.is_empty())
        .collect()
}

/// `2.24.0`, `v2.29.1`, `5.8.1`, `2.40.3-desktop.1` → at least [`MIN_COMPOSE`]?
fn compose_supported(version: &str) -> bool {
    let mut parts = version
        .trim()
        .trim_start_matches('v')
        .split(['.', '-', '+'])
        .map(str::parse::<u64>);
    match (parts.next(), parts.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => (major, minor) >= MIN_COMPOSE,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> HarborLayout {
        HarborLayout::new("/w/.kiti/registry/harbor")
    }

    fn settings() -> HarborSettings {
        HarborSettings {
            hostname: "10.0.0.5".into(),
            port: 9443,
            tls_cert: "/w/.kiti/pki/registry/tls.crt".into(),
            tls_key: "/w/.kiti/pki/registry/tls.key".into(),
            admin_password: SecretString::from("admin-secret".to_owned()),
            db_password: SecretString::from("db-secret".to_owned()),
            trivy: false,
        }
    }

    #[test]
    fn config_has_paths_ports_and_secrets() {
        let text = harbor_config(&layout(), &settings()).unwrap();
        let v: serde_json::Value = serde_norway::from_str(&text).unwrap();
        assert_eq!(v["hostname"], "10.0.0.5");
        assert_eq!(v["https"]["port"], 9443);
        assert_eq!(v["https"]["certificate"], "/w/.kiti/pki/registry/tls.crt");
        assert_eq!(v["https"]["private_key"], "/w/.kiti/pki/registry/tls.key");
        assert_eq!(v["harbor_admin_password"], "admin-secret");
        assert_eq!(v["database"]["password"], "db-secret");
        assert_eq!(v["data_volume"], "/w/.kiti/registry/harbor/data");
        assert_eq!(
            v["log"]["local"]["location"],
            "/w/.kiti/registry/harbor/logs"
        );
        assert_eq!(v["_version"], "2.16.0");
        assert!(v.get("trivy").is_none());
        // Deterministic, so re-runs can compare bytes.
        assert_eq!(text, harbor_config(&layout(), &settings()).unwrap());
    }

    /// Harbor reads it as YAML 1.1, where more than `true` is not a string.
    #[test]
    fn the_admin_password_is_always_quoted() {
        for (password, line) in [
            ("yes", r#""yes""#),
            ("1_000", r#""1_000""#),
            ("12:30:45", r#""12:30:45""#),
            ("plain", r#""plain""#),
            (r#"a"b\c: #'"#, r#""a\"b\\c: #'""#),
        ] {
            let s = HarborSettings {
                admin_password: SecretString::from(password.to_owned()),
                ..settings()
            };
            let text = harbor_config(&layout(), &s).unwrap();
            let line = format!("harbor_admin_password: {line}");
            assert!(text.lines().any(|l| l == line), "{line}\n{text}");
            let v: serde_json::Value = serde_norway::from_str(&text).unwrap();
            assert_eq!(v["harbor_admin_password"], password);
        }
    }

    #[test]
    fn passwords_the_env_file_changes_are_refused() {
        let check = |p: &str| check_harbor_password(&SecretString::from(p.to_owned()));
        for p in [
            "pa$word",
            "$x",
            "a #b",
            "a\u{a0}#b",
            " a",
            "a\t",
            "a\nb",
            "a\u{a0}",
            "a\u{7f}",
            "'a'",
            "\"a",
        ] {
            let e = check(p).unwrap_err();
            assert!(matches!(e, RegistryError::HarborPassword), "{p:?}: {e:?}");
        }
        for p in [
            "a#b",
            "#a",
            "a'b\"",
            r"a\b",
            "a`b",
            "yes",
            "1_000",
            "-_=&<>%{}",
            "pässword",
            "correct horse battery",
        ] {
            check(p).unwrap();
        }
    }

    #[test]
    fn trivy_section_service_and_flag() {
        let with = HarborSettings {
            trivy: true,
            ..settings()
        };
        let v: serde_json::Value =
            serde_norway::from_str(&harbor_config(&layout(), &with).unwrap()).unwrap();
        assert_eq!(v["trivy"]["security_check"], "vuln");
        assert_eq!(v["trivy"]["skip_update"], true);
        assert_eq!(v["trivy"]["offline_scan"], true);

        let text =
            harbor_compose_override("kiti-harbor-abc", "10.0.0.5".parse().unwrap(), 9443, true);
        let rendered: Value = serde_norway::from_str(&text).unwrap();
        let adapter = &rendered["services"]["trivy-adapter"];
        assert_eq!(
            adapter["image"].as_str().unwrap(),
            format!(
                "docker.io/goharbor/trivy-adapter-photon:v2.16.0@sha256:{}",
                TRIVY.2
            )
        );
        assert_eq!(
            adapter["container_name"].as_str(),
            Some("kiti-harbor-abc-trivy-adapter")
        );
        assert!(adapter.get("ports").is_none(), "not published");

        let h = Harbor::new(layout(), "abc").with_trivy(true);
        let argv = h
            .prepare_argv(Path::new("/w/.kiti/pki/registry"), PullPolicy::Never)
            .unwrap();
        assert_eq!(
            &argv[argv.len() - 3..],
            [HARBOR_PREPARE_IMAGE, "prepare", "--with-trivy"]
        );
        assert_eq!(project_services(true).len(), SERVICES.len() + 1);
    }

    #[test]
    fn trivy_db_unpacks_offline_as_the_scanner() {
        let h = Harbor::new(layout(), "abc").with_trivy(true);
        let argv = h
            .unpack_trivy_db_argv(
                Path::new("/w/.kiti/registry/harbor/db.tar.gz"),
                &TRIVY_JAVA_DB,
            )
            .unwrap();
        let s = argv.join(" ");
        assert!(s.contains("--network none --cap-drop ALL"), "{s}");
        assert!(s.contains("--user 10000:10000"), "{s}");
        assert!(
            s.contains("/w/.kiti/registry/harbor/data/trivy-adapter/trivy:/cache:z"),
            "{s}"
        );
        assert_eq!(argv.last().unwrap(), "--xform=s,^,java-db/,");
        for db in [TRIVY_DB, TRIVY_JAVA_DB] {
            assert!(db.reference.contains("@sha256:"), "{}", db.reference);
        }
    }

    #[test]
    fn settings_debug_hides_secrets() {
        let d = format!("{:?}", settings());
        assert!(!d.contains("secret\""), "{d}");
        assert!(!d.contains("admin-secret") && !d.contains("db-secret"));
    }

    #[test]
    fn hostname_avoids_loopback_ip() {
        assert_eq!(harbor_hostname("127.0.0.1".parse().unwrap()), "localhost");
        assert_eq!(harbor_hostname("::1".parse().unwrap()), "localhost");
        assert_eq!(harbor_hostname("10.1.2.3".parse().unwrap()), "10.1.2.3");
        assert_eq!(harbor_hostname("fd00::5".parse().unwrap()), "[fd00::5]");
    }

    #[test]
    fn override_pins_images_and_publishes_https_only() {
        let text =
            harbor_compose_override("kiti-harbor-abc", "10.0.0.5".parse().unwrap(), 9443, false);
        assert!(text.contains("ports: !override"), "{text}");
        assert!(text.contains("ports: !reset []"), "{text}");
        let v: Value = serde_norway::from_str(&text).unwrap();
        let services = v["services"].as_mapping().unwrap();
        assert_eq!(services.len(), SERVICES.len());
        for (name, svc) in services {
            let name = name.as_str().unwrap();
            assert_eq!(
                svc["container_name"].as_str().unwrap(),
                format!("kiti-harbor-abc-{name}")
            );
            let image = svc["image"].as_str().unwrap();
            assert!(image.contains(":v2.16.0@sha256:"), "{image}");
        }
        let Value::Tagged(ports) = &services["proxy"]["ports"] else {
            panic!("proxy ports must be tagged")
        };
        assert_eq!(ports.tag, Tag::new("override"));
        let p = &ports.value[0];
        assert_eq!(p["target"].as_u64(), Some(8443));
        assert_eq!(p["published"].as_str(), Some("9443"));
        assert_eq!(p["host_ip"].as_str(), Some("10.0.0.5"));
        assert_eq!(ports.value.as_sequence().unwrap().len(), 1);
    }

    #[test]
    fn prepare_argv_mounts_only_what_it_needs() {
        let h = Harbor::new(layout(), "abc");
        let argv = h
            .prepare_argv(Path::new("/w/.kiti/pki/registry"), PullPolicy::IfNotPresent)
            .unwrap();
        assert_eq!(&argv[..3], ["docker", "run", "--rm"]);
        assert!(!argv.iter().any(|a| a == "--privileged"));
        assert!(argv.windows(2).any(|w| w == ["--network", "none"]));
        assert!(argv.windows(2).any(|w| w == ["--cap-drop", "ALL"]));
        assert!(argv.windows(2).any(|w| w == ["--pull", "missing"]));
        let vols: Vec<_> = argv
            .windows(2)
            .filter(|w| w[0] == "-v")
            .map(|w| w[1].as_str())
            .collect();
        assert_eq!(
            vols,
            [
                "/w/.kiti/registry/harbor/harbor.yml:/input/harbor.yml:ro,z",
                "/w/.kiti/registry/harbor/data:/data:z",
                "/w/.kiti/registry/harbor/compose:/compose_location:z",
                "/w/.kiti/registry/harbor/compose/common/config:/config:z",
                "/w/.kiti/pki/registry:/hostfs/w/.kiti/pki/registry:ro,z",
            ]
        );
        assert_eq!(&argv[argv.len() - 2..], [HARBOR_PREPARE_IMAGE, "prepare"]);
    }

    #[test]
    fn mount_paths_with_colon_are_refused() {
        let h = Harbor::new(HarborLayout::new("/w:x/harbor"), "abc");
        assert!(matches!(h.purge_argv(), Err(RegistryError::Path { .. })));
    }

    #[test]
    fn compose_argv() {
        let h = Harbor::new(layout(), "abc");
        assert_eq!(h.project(), "kiti-harbor-abc");
        let argv = h.up_argv(PullPolicy::Never, true).unwrap();
        assert_eq!(
            argv,
            [
                "docker",
                "compose",
                "-p",
                "kiti-harbor-abc",
                "-f",
                "/w/.kiti/registry/harbor/compose/docker-compose.yml",
                "-f",
                "/w/.kiti/registry/harbor/compose.override.yml",
                "up",
                "-d",
                "--pull",
                "never",
                "--quiet-pull",
                "--remove-orphans",
                "--force-recreate",
            ]
        );
        assert!(
            !h.up_argv(PullPolicy::Always, false)
                .unwrap()
                .contains(&"--force-recreate".to_owned())
        );
    }

    #[test]
    fn helper_argvs() {
        let h = Harbor::new(layout(), "abc");
        let own = h.own_env_files_argv("1000:1000").unwrap();
        assert!(own.windows(3).any(|w| w == ["-exec", "chown", "1000:1000"]));
        let purge = h.purge_argv().unwrap();
        assert!(purge.contains(&"/w/.kiti/registry/harbor:/purge:z".to_owned()));
        assert_eq!(&purge[purge.len() - 3..], ["-mindepth", "1", "-delete"]);
    }

    #[test]
    fn ps_output_parses() {
        let cs = parse_ps(
            "kiti-harbor-abc-core\tcore\trunning\thealthy\nkiti-harbor-abc-log\tlog\texited\t\n\n",
        );
        assert_eq!(cs.len(), 2);
        assert_eq!(cs[1].service, "log");
        assert_eq!(cs[1].state, "exited");
        assert!(cs[0].ready() && !cs[1].ready());
    }

    #[test]
    fn compose_versions() {
        for (v, ok) in [
            ("2.24.0", true),
            ("v2.29.1", true),
            ("5.8.1", true),
            ("2.40.3-desktop.1", true),
            ("2.23.9", false),
            ("1.29.2", false),
            ("garbage", false),
        ] {
            assert_eq!(compose_supported(v), ok, "{v}");
        }
    }
}

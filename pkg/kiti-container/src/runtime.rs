// SPDX-License-Identifier: Apache-2.0
//! Connection to a Docker-API-compatible runtime (Docker or Podman) and the
//! operations kiti needs on it.

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use bollard::Docker;
use bollard::auth::DockerCredentials;
use bollard::models::{
    ContainerInspectResponse, ContainerStateStatusEnum, HealthStatusEnum, NetworkCreateRequest,
    SystemVersion,
};
use bollard::query_parameters::{
    CreateContainerOptionsBuilder, CreateImageOptionsBuilder, ListContainersOptionsBuilder,
    LogsOptionsBuilder, PushImageOptionsBuilder, RemoveContainerOptionsBuilder,
    StopContainerOptionsBuilder, TagImageOptionsBuilder,
};
use futures::StreamExt;
use secrecy::{ExposeSecret, SecretString};
use tracing::{debug, info};

use crate::error::{ContainerError, is_conflict, is_not_found};
use crate::reference::ImageRef;
use crate::spec::{
    ContainerSpec, LABEL_MANAGED, LABEL_SPEC_HASH, LABEL_WORKSPACE, Network, valid_container_name,
};

/// Per-request timeout of the runtime client, in seconds.
const CLIENT_TIMEOUT_SECS: u64 = 120;

/// Upper bound of [`Runtime::export_image`].
const EXPORT_TIMEOUT: Duration = Duration::from_hours(1);
/// How long a candidate endpoint may take to answer a ping.
const PING_TIMEOUT: Duration = Duration::from_secs(5);
/// Poll interval of [`Runtime::wait_healthy`].
const HEALTH_POLL: Duration = Duration::from_millis(500);
/// Log lines attached to health/exit errors.
const ERROR_LOG_LINES: usize = 20;
/// Grace period when stopping a container that is about to be recreated.
const RECREATE_STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// Which runtime to look for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RuntimePreference {
    /// `DOCKER_HOST`, then the Docker socket, then rootless and rootful Podman.
    #[default]
    Auto,
    /// `DOCKER_HOST` or `/var/run/docker.sock`; the daemon must be Docker.
    Docker,
    /// `CONTAINER_HOST`, rootless then rootful Podman socket; must be Podman.
    Podman,
}

/// The runtime that answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeKind {
    Docker,
    Podman,
}

impl fmt::Display for RuntimeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Docker => "docker",
            Self::Podman => "podman",
        })
    }
}

/// Image pull policy for [`Runtime::ensure_image`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PullPolicy {
    /// Pull only if the image is not present locally.
    #[default]
    IfNotPresent,
    /// Always pull (refreshes moving tags).
    Always,
    /// Never pull; fail if the image is missing (air-gapped hosts).
    Never,
}

/// Registry credentials, resolved by the caller just before use.
#[derive(Clone)]
pub struct RegistryAuth {
    username: String,
    password: SecretString,
    server: Option<String>,
}

impl RegistryAuth {
    pub fn basic(username: impl Into<String>, password: SecretString) -> Self {
        Self {
            username: username.into(),
            password,
            server: None,
        }
    }

    /// Registry address the credentials are for (e.g. `registry.local:5000`).
    #[must_use]
    pub fn server(mut self, server: impl Into<String>) -> Self {
        self.server = Some(server.into());
        self
    }

    fn credentials(&self) -> DockerCredentials {
        DockerCredentials {
            username: Some(self.username.clone()),
            password: Some(self.password.expose_secret().to_owned()),
            serveraddress: self.server.clone(),
            ..DockerCredentials::default()
        }
    }
}

impl fmt::Debug for RegistryAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegistryAuth")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("server", &self.server)
            .finish()
    }
}

/// Result of [`Runtime::ensure_running`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnsureOutcome {
    /// No container existed; one was created and started.
    Created,
    /// The existing container did not match and was replaced.
    Recreated(RecreateReason),
    /// The container matched and was already running.
    Unchanged,
    /// The container matched but was stopped or paused; it was started.
    Started,
}

/// Why [`Runtime::ensure_running`] replaced a container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecreateReason {
    /// The spec hash label differs (`old` is `None` if the label was missing).
    SpecChanged { old: Option<String>, new: String },
    /// Same spec, but the image reference now resolves to another image.
    ImageChanged { old: String, new: String },
}

impl fmt::Display for RecreateReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let short = |s: &str| s.chars().take(12).collect::<String>();
        match self {
            Self::SpecChanged { old, new } => write!(
                f,
                "spec changed ({} → {})",
                old.as_deref().map_or_else(|| "none".into(), short),
                short(new)
            ),
            Self::ImageChanged { old, new } => {
                write!(f, "image changed ({} → {})", short(old), short(new))
            }
        }
    }
}

/// Lifecycle status of a container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContainerStatus {
    Created,
    Running,
    Paused,
    Restarting,
    Removing,
    Exited,
    Dead,
    Other(String),
}

impl fmt::Display for ContainerStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Created => "created",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Restarting => "restarting",
            Self::Removing => "removing",
            Self::Exited => "exited",
            Self::Dead => "dead",
            Self::Other(s) => s,
        })
    }
}

/// Healthcheck status; absent if the container has no healthcheck.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthStatus {
    Starting,
    Healthy,
    Unhealthy,
}

/// Snapshot of a container's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerState {
    pub status: ContainerStatus,
    pub health: Option<HealthStatus>,
    pub exit_code: Option<i64>,
}

impl fmt::Display for ContainerState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.status)?;
        match self.health {
            Some(HealthStatus::Starting) => write!(f, " (health: starting)"),
            Some(HealthStatus::Healthy) => write!(f, " (health: healthy)"),
            Some(HealthStatus::Unhealthy) => write!(f, " (health: unhealthy)"),
            None => Ok(()),
        }
    }
}

/// A kiti-managed container as listed by [`Runtime::list_managed`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedContainer {
    pub id: String,
    pub name: String,
    pub image: String,
    /// Runtime-reported state (`running`, `exited`, …).
    pub state: String,
    pub spec_hash: Option<String>,
}

/// A connected container runtime. Docker and Podman both speak the Docker
/// Engine API, so one type serves both.
#[derive(Debug, Clone)]
pub struct Runtime {
    docker: Docker,
    kind: RuntimeKind,
    version: String,
    endpoint: String,
    rootless: bool,
}

/// A place to look for a runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Endpoint {
    /// A `unix://`, `tcp://` or `http://` URI from the environment.
    Uri {
        var: &'static str,
        uri: String,
    },
    Socket(PathBuf),
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Uri { var, uri } => write!(f, "{var}={uri}"),
            Self::Socket(p) => write!(f, "unix://{}", p.display()),
        }
    }
}

/// Endpoints to try, in order. `env` is the environment lookup (injected
/// so tests do not depend on the process environment).
fn candidates(pref: RuntimePreference, env: &dyn Fn(&str) -> Option<String>) -> Vec<Endpoint> {
    let var = |name: &'static str| {
        env(name)
            .filter(|v| !v.trim().is_empty())
            .map(|uri| Endpoint::Uri { var: name, uri })
    };
    let docker_sock = || Endpoint::Socket(PathBuf::from("/var/run/docker.sock"));
    let rootless_podman = || {
        env("XDG_RUNTIME_DIR")
            .filter(|d| d.starts_with('/'))
            .map(|d| Endpoint::Socket(PathBuf::from(d).join("podman/podman.sock")))
    };
    let rootful_podman = || Endpoint::Socket(PathBuf::from("/run/podman/podman.sock"));

    let mut out = Vec::new();
    match pref {
        RuntimePreference::Auto => {
            out.extend(var("DOCKER_HOST"));
            out.push(docker_sock());
            out.extend(rootless_podman());
            out.push(rootful_podman());
        }
        RuntimePreference::Docker => {
            out.extend(var("DOCKER_HOST"));
            out.push(docker_sock());
        }
        RuntimePreference::Podman => {
            out.extend(var("CONTAINER_HOST"));
            out.extend(rootless_podman());
            out.push(rootful_podman());
        }
    }
    out.dedup();
    out
}

fn detect_kind(v: &SystemVersion) -> RuntimeKind {
    let podman = |s: &str| s.to_ascii_lowercase().contains("podman");
    let in_components = v.components.iter().flatten().any(|c| podman(&c.name));
    let in_platform = v.platform.as_ref().is_some_and(|p| podman(&p.name));
    if in_components || in_platform {
        RuntimeKind::Podman
    } else {
        RuntimeKind::Docker
    }
}

/// The client, its server's version and whether that runs without root.
async fn probe(endpoint: &Endpoint) -> Result<(Docker, SystemVersion, bool), String> {
    let docker = match endpoint {
        Endpoint::Uri { uri, .. } => Docker::connect_with_host(uri),
        Endpoint::Socket(p) => {
            if !p.exists() {
                return Err("socket not found".into());
            }
            // Unpinned: `/version` goes out without an API prefix, so a
            // daemon older than this client still answers the negotiation.
            Docker::connect_with_host(&format!("unix://{}", p.to_string_lossy()))
                .map(|d| d.with_timeout(Duration::from_secs(CLIENT_TIMEOUT_SECS)))
        }
    }
    .map_err(|e| e.to_string())?;
    // Negotiate first: a daemon older than the client's API version
    // rejects every versioned request, the ping included.
    let docker = match tokio::time::timeout(PING_TIMEOUT, docker.negotiate_version()).await {
        Err(_) => return Err(format!("no answer within {PING_TIMEOUT:?}")),
        Ok(Err(e)) => return Err(e.to_string()),
        Ok(Ok(d)) => d,
    };
    match tokio::time::timeout(PING_TIMEOUT, docker.ping()).await {
        Err(_) => return Err(format!("no answer within {PING_TIMEOUT:?}")),
        Ok(Err(e)) => return Err(e.to_string()),
        Ok(Ok(_)) => {}
    }
    let version = docker.version().await.map_err(|e| e.to_string())?;
    let info = docker.info().await.map_err(|e| e.to_string())?;
    let rootless = is_rootless(&info.security_options.unwrap_or_default());
    Ok((docker, version, rootless))
}

/// Docker and Podman both say so in their security options.
fn is_rootless(security_options: &[String]) -> bool {
    security_options
        .iter()
        .any(|o| o.split(',').any(|f| f == "name=rootless"))
}

fn status_of(s: Option<ContainerStateStatusEnum>) -> ContainerStatus {
    match s {
        Some(ContainerStateStatusEnum::CREATED) => ContainerStatus::Created,
        Some(ContainerStateStatusEnum::RUNNING) => ContainerStatus::Running,
        Some(ContainerStateStatusEnum::PAUSED) => ContainerStatus::Paused,
        Some(ContainerStateStatusEnum::RESTARTING) => ContainerStatus::Restarting,
        Some(ContainerStateStatusEnum::REMOVING) => ContainerStatus::Removing,
        Some(ContainerStateStatusEnum::EXITED | ContainerStateStatusEnum::STOPPED) => {
            ContainerStatus::Exited
        }
        Some(ContainerStateStatusEnum::DEAD) => ContainerStatus::Dead,
        Some(other) => ContainerStatus::Other(other.to_string()),
        None => ContainerStatus::Other("unknown".into()),
    }
}

fn state_of(c: &ContainerInspectResponse) -> ContainerState {
    let st = c.state.as_ref();
    let health = st
        .and_then(|s| s.health.as_ref())
        .and_then(|h| match h.status {
            Some(HealthStatusEnum::STARTING) => Some(HealthStatus::Starting),
            Some(HealthStatusEnum::HEALTHY) => Some(HealthStatus::Healthy),
            Some(HealthStatusEnum::UNHEALTHY) => Some(HealthStatus::Unhealthy),
            _ => None,
        });
    ContainerState {
        status: status_of(st.and_then(|s| s.status)),
        health,
        exit_code: st.and_then(|s| s.exit_code),
    }
}

fn labels_of(c: &ContainerInspectResponse) -> HashMap<String, String> {
    c.config
        .as_ref()
        .and_then(|cfg| cfg.labels.clone())
        .unwrap_or_default()
}

/// Image ids compare equal with or without the `sha256:` prefix (Podman
/// and Docker differ here).
fn same_image_id(a: &str, b: &str) -> bool {
    a.trim_start_matches("sha256:") == b.trim_start_matches("sha256:")
}

fn check_name(name: &str) -> Result<(), ContainerError> {
    if valid_container_name(name) {
        Ok(())
    } else {
        Err(ContainerError::InvalidSpec {
            name: name.into(),
            reason: "names must match [a-zA-Z0-9][a-zA-Z0-9_.-]*".into(),
        })
    }
}

impl Runtime {
    /// Find and connect to a runtime according to `pref`. Each candidate is
    /// pinged; the first that answers (and matches `pref`) wins.
    pub async fn connect(pref: RuntimePreference) -> Result<Self, ContainerError> {
        Self::connect_with_env(pref, &|k| std::env::var(k).ok()).await
    }

    async fn connect_with_env(
        pref: RuntimePreference,
        env: &(dyn Fn(&str) -> Option<String> + Sync),
    ) -> Result<Self, ContainerError> {
        let mut tried = Vec::new();
        for endpoint in candidates(pref, env) {
            match probe(&endpoint).await {
                Ok((docker, v, rootless)) => {
                    let kind = detect_kind(&v);
                    let wanted = match pref {
                        RuntimePreference::Auto => None,
                        RuntimePreference::Docker => Some(RuntimeKind::Docker),
                        RuntimePreference::Podman => Some(RuntimeKind::Podman),
                    };
                    if wanted.is_some_and(|w| w != kind) {
                        tried.push(format!("{endpoint}: answered, but is {kind}"));
                        continue;
                    }
                    let version = v.version.unwrap_or_else(|| "unknown".into());
                    info!(runtime = %kind, %version, endpoint = %endpoint, "container runtime connected");
                    return Ok(Self {
                        docker,
                        kind,
                        version,
                        endpoint: endpoint.to_string(),
                        rootless,
                    });
                }
                Err(reason) => {
                    debug!(endpoint = %endpoint, %reason, "runtime candidate rejected");
                    tried.push(format!("{endpoint}: {reason}"));
                }
            }
        }
        Err(ContainerError::NoRuntime { tried })
    }

    pub fn kind(&self) -> RuntimeKind {
        self.kind
    }

    /// Whether the runtime runs without root, in a user namespace.
    pub fn is_rootless(&self) -> bool {
        self.rootless
    }

    /// The container user ([`ContainerSpec::user`](crate::ContainerSpec::user))
    /// that owns `path` on the host, so that it can read private files there.
    /// A rootless runtime maps the user it runs as to root in its containers,
    /// and that user's own number to another one.
    pub fn owner_of(&self, path: &std::path::Path) -> std::io::Result<String> {
        use std::os::unix::fs::MetadataExt as _;
        if self.rootless {
            return Ok("0:0".into());
        }
        let m = std::fs::metadata(path)?;
        Ok(format!("{}:{}", m.uid(), m.gid()))
    }

    /// Server version string as reported by the runtime.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The endpoint that answered (for diagnostics).
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Make sure `image` is available locally according to `policy`.
    pub async fn ensure_image(
        &self,
        image: &str,
        policy: PullPolicy,
        auth: Option<&RegistryAuth>,
    ) -> Result<(), ContainerError> {
        let parsed = ImageRef::parse(image)?;
        if policy != PullPolicy::Always && self.image_id(image).await?.is_some() {
            debug!(image, "image present");
            return Ok(());
        }
        if policy == PullPolicy::Never {
            return Err(ContainerError::ImageMissing {
                image: image.into(),
            });
        }
        info!(image, "pulling image");
        let opts = CreateImageOptionsBuilder::new()
            .from_image(parsed.repository)
            .tag(parsed.tag_or_latest())
            .build();
        let mut stream =
            self.docker
                .create_image(Some(opts), None, auth.map(RegistryAuth::credentials));
        while let Some(item) = stream.next().await {
            let item = item.map_err(|e| ContainerError::Pull {
                image: image.into(),
                message: e.to_string(),
            })?;
            if let Some(msg) = item.error_detail.and_then(|d| d.message) {
                return Err(ContainerError::Pull {
                    image: image.into(),
                    message: msg,
                });
            }
            debug!(
                image,
                layer = item.id.as_deref().unwrap_or(""),
                status = item.status.as_deref().unwrap_or(""),
                "pull progress"
            );
        }
        // Some registries end the stream "successfully" without the image.
        if self.image_id(image).await?.is_none() {
            return Err(ContainerError::Pull {
                image: image.into(),
                message: "pull finished but the image is not present".into(),
            });
        }
        Ok(())
    }

    /// Local image id of `image`, `None` if absent.
    async fn image_id(&self, image: &str) -> Result<Option<String>, ContainerError> {
        let opts = None::<bollard::query_parameters::InspectImageOptions>;
        match self.docker.inspect_image(image, opts).await {
            Ok(i) => Ok(Some(i.id.unwrap_or_default())),
            Err(e) if is_not_found(&e) => Ok(None),
            Err(e) => Err(ContainerError::api("inspect image", image, e)),
        }
    }

    async fn inspect_opt(
        &self,
        name: &str,
    ) -> Result<Option<ContainerInspectResponse>, ContainerError> {
        match self.docker.inspect_container(name, None).await {
            Ok(c) => Ok(Some(c)),
            Err(e) if is_not_found(&e) => Ok(None),
            Err(e) => Err(ContainerError::api("inspect container", name, e)),
        }
    }

    async fn inspect_managed(
        &self,
        name: &str,
    ) -> Result<ContainerInspectResponse, ContainerError> {
        check_name(name)?;
        let c = self
            .inspect_opt(name)
            .await?
            .ok_or_else(|| ContainerError::NotFound {
                kind: "container",
                name: name.into(),
            })?;
        let labels = labels_of(&c);
        if labels.get(LABEL_MANAGED).map(String::as_str) != Some("true") {
            return Err(ContainerError::NotManaged {
                name: name.into(),
                workspace: labels.get(LABEL_WORKSPACE).cloned().unwrap_or_default(),
            });
        }
        Ok(c)
    }

    /// Bring the container described by `spec` to "running, matching spec".
    ///
    /// The image must be present (see [`Self::ensure_image`]). An existing
    /// container is kept if its spec-hash label matches and it runs the
    /// image `spec.image()` currently resolves to; otherwise it is stopped,
    /// removed and recreated. Containers not created by kiti for the same
    /// workspace are never touched ([`ContainerError::NotManaged`]).
    pub async fn ensure_running(
        &self,
        spec: &ContainerSpec,
    ) -> Result<EnsureOutcome, ContainerError> {
        let body = spec.create_body()?;
        let want_hash = spec.spec_hash();
        let name = spec.name();
        let image_id =
            self.image_id(spec.image())
                .await?
                .ok_or_else(|| ContainerError::ImageMissing {
                    image: spec.image().into(),
                })?;

        let Some(existing) = self.inspect_opt(name).await? else {
            self.create_and_start(spec, body).await?;
            info!(container = name, "container created");
            return Ok(EnsureOutcome::Created);
        };

        let labels = labels_of(&existing);
        let ours = labels.get(LABEL_MANAGED).map(String::as_str) == Some("true")
            && labels.get(LABEL_WORKSPACE).map(String::as_str) == Some(spec.workspace());
        if !ours {
            return Err(ContainerError::NotManaged {
                name: name.into(),
                workspace: spec.workspace().into(),
            });
        }

        let have_hash = labels.get(LABEL_SPEC_HASH).cloned();
        let have_image = existing.image.clone().unwrap_or_default();
        let reason = if have_hash.as_deref() != Some(&want_hash) {
            Some(RecreateReason::SpecChanged {
                old: have_hash,
                new: want_hash,
            })
        } else if !same_image_id(&have_image, &image_id) {
            Some(RecreateReason::ImageChanged {
                old: have_image,
                new: image_id,
            })
        } else {
            None
        };

        if let Some(reason) = reason {
            info!(container = name, %reason, "recreating container");
            self.stop_unchecked(name, RECREATE_STOP_TIMEOUT).await?;
            self.remove_unchecked(name, true).await?;
            self.create_and_start(spec, body).await?;
            return Ok(EnsureOutcome::Recreated(reason));
        }

        match state_of(&existing).status {
            ContainerStatus::Running | ContainerStatus::Restarting => Ok(EnsureOutcome::Unchanged),
            ContainerStatus::Paused => {
                self.docker
                    .unpause_container(name)
                    .await
                    .map_err(|e| ContainerError::api("unpause container", name, e))?;
                Ok(EnsureOutcome::Started)
            }
            _ => {
                self.start(name).await?;
                info!(container = name, "container started");
                Ok(EnsureOutcome::Started)
            }
        }
    }

    async fn create_and_start(
        &self,
        spec: &ContainerSpec,
        body: bollard::models::ContainerCreateBody,
    ) -> Result<(), ContainerError> {
        if let Network::Named(net) = spec.network() {
            self.ensure_network(net, spec.workspace()).await?;
        }
        let opts = CreateContainerOptionsBuilder::new()
            .name(spec.name())
            .build();
        self.docker
            .create_container(Some(opts), body)
            .await
            .map_err(|e| ContainerError::api("create container", spec.name(), e))?;
        self.start(spec.name()).await
    }

    async fn start(&self, name: &str) -> Result<(), ContainerError> {
        self.docker
            .start_container(name, None)
            .await
            .map(drop)
            .map_err(|e| ContainerError::api("start container", name, e))
    }

    /// Create bridge network `name` (labelled as managed) if it is missing.
    async fn ensure_network(&self, name: &str, workspace: &str) -> Result<(), ContainerError> {
        match self.docker.inspect_network(name, None).await {
            Ok(_) => return Ok(()),
            Err(e) if is_not_found(&e) => {}
            Err(e) => return Err(ContainerError::api("inspect network", name, e)),
        }
        let labels = HashMap::from([
            (LABEL_MANAGED.to_owned(), "true".to_owned()),
            (LABEL_WORKSPACE.to_owned(), workspace.to_owned()),
        ]);
        let req = NetworkCreateRequest {
            name: name.into(),
            driver: Some("bridge".into()),
            labels: Some(labels),
            ..NetworkCreateRequest::default()
        };
        match self.docker.create_network(req).await {
            Ok(_) => {
                info!(network = name, "network created");
                Ok(())
            }
            // Created concurrently by someone else: fine.
            Err(e) if is_conflict(&e) => Ok(()),
            Err(e) => Err(ContainerError::api("create network", name, e)),
        }
    }

    /// Stop a kiti-managed container, waiting up to `timeout` before it is
    /// killed. Stopping a stopped container is a no-op.
    pub async fn stop(&self, name: &str, timeout: Duration) -> Result<(), ContainerError> {
        self.inspect_managed(name).await?;
        self.stop_unchecked(name, timeout).await
    }

    async fn stop_unchecked(&self, name: &str, timeout: Duration) -> Result<(), ContainerError> {
        let secs = i32::try_from(timeout.as_secs()).unwrap_or(i32::MAX);
        let opts = StopContainerOptionsBuilder::new().t(secs).build();
        match self.docker.stop_container(name, Some(opts)).await {
            Ok(_) => Ok(()),
            Err(e) if is_not_found(&e) => Ok(()),
            Err(e) => Err(ContainerError::api("stop container", name, e)),
        }
    }

    /// Remove a kiti-managed container (`force` also removes a running one).
    /// Removing a container that does not exist is a no-op.
    pub async fn remove(&self, name: &str, force: bool) -> Result<(), ContainerError> {
        match self.inspect_managed(name).await {
            Ok(_) => self.remove_unchecked(name, force).await,
            Err(ContainerError::NotFound { .. }) => Ok(()),
            Err(e) => Err(e),
        }
    }

    async fn remove_unchecked(&self, name: &str, force: bool) -> Result<(), ContainerError> {
        // Anonymous volumes go with the container; named volumes stay.
        let opts = RemoveContainerOptionsBuilder::new()
            .force(force)
            .v(true)
            .build();
        match self.docker.remove_container(name, Some(opts)).await {
            Ok(()) => Ok(()),
            Err(e) if is_not_found(&e) => Ok(()),
            Err(e) => Err(ContainerError::api("remove container", name, e)),
        }
    }

    /// All containers (running or not) kiti created for `workspace_id`.
    pub async fn list_managed(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<ManagedContainer>, ContainerError> {
        let filters = HashMap::from([(
            "label",
            vec![
                format!("{LABEL_MANAGED}=true"),
                format!("{LABEL_WORKSPACE}={workspace_id}"),
            ],
        )]);
        let opts = ListContainersOptionsBuilder::new()
            .all(true)
            .filters(&filters)
            .build();
        let list = self
            .docker
            .list_containers(Some(opts))
            .await
            .map_err(|e| ContainerError::api("list containers", workspace_id, e))?;
        Ok(list
            .into_iter()
            .map(|c| {
                let name = c
                    .names
                    .and_then(|n| n.into_iter().next())
                    .map(|n| n.trim_start_matches('/').to_owned())
                    .unwrap_or_default();
                ManagedContainer {
                    id: c.id.unwrap_or_default(),
                    name,
                    image: c.image.unwrap_or_default(),
                    state: c
                        .state
                        .as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_default(),
                    spec_hash: c.labels.and_then(|mut l| l.remove(LABEL_SPEC_HASH)),
                }
            })
            .collect())
    }

    /// Current state of container `name` (any container, read-only).
    pub async fn inspect_state(&self, name: &str) -> Result<ContainerState, ContainerError> {
        check_name(name)?;
        let c = self
            .inspect_opt(name)
            .await?
            .ok_or_else(|| ContainerError::NotFound {
                kind: "container",
                name: name.into(),
            })?;
        Ok(state_of(&c))
    }

    /// Wait until `name` is healthy (or simply running, if it has no
    /// healthcheck). Fails fast if it turns unhealthy or exits; on timeout
    /// the error carries the last log lines.
    pub async fn wait_healthy(&self, name: &str, timeout: Duration) -> Result<(), ContainerError> {
        let deadline = Instant::now() + timeout;
        loop {
            let st = self.inspect_state(name).await?;
            match (&st.status, st.health) {
                (ContainerStatus::Running, Some(HealthStatus::Healthy) | None) => return Ok(()),
                (ContainerStatus::Running, Some(HealthStatus::Unhealthy)) => {
                    let logs = self.logs_for_error(name).await;
                    return Err(ContainerError::Unhealthy {
                        name: name.into(),
                        logs,
                    });
                }
                (ContainerStatus::Exited | ContainerStatus::Dead, _) => {
                    let logs = self.logs_for_error(name).await;
                    return Err(ContainerError::Exited {
                        name: name.into(),
                        status: st.status.to_string(),
                        exit_code: st.exit_code,
                        logs,
                    });
                }
                _ => {}
            }
            if Instant::now() >= deadline {
                let logs = self.logs_for_error(name).await;
                return Err(ContainerError::HealthTimeout {
                    name: name.into(),
                    timeout,
                    status: st.to_string(),
                    logs,
                });
            }
            tokio::time::sleep(HEALTH_POLL).await;
        }
    }

    async fn logs_for_error(&self, name: &str) -> String {
        self.logs_tail(name, ERROR_LOG_LINES)
            .await
            .unwrap_or_else(|e| format!("<logs unavailable: {e}>"))
    }

    /// The last `n` lines of stdout and stderr, interleaved as written.
    pub async fn logs_tail(&self, name: &str, n: usize) -> Result<String, ContainerError> {
        check_name(name)?;
        let opts = LogsOptionsBuilder::new()
            .stdout(true)
            .stderr(true)
            .tail(&n.to_string())
            .build();
        let mut stream = self.docker.logs(name, Some(opts));
        let mut out = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| match e {
                e if is_not_found(&e) => ContainerError::NotFound {
                    kind: "container",
                    name: name.into(),
                },
                e => ContainerError::api("container logs", name, e),
            })?;
            out.extend_from_slice(&chunk.into_bytes());
        }
        Ok(kiti_core::redact::redact_owned(
            String::from_utf8_lossy(&out).into_owned(),
        ))
    }

    /// Write local image `image` (`repo[:tag]` or an id) to `dst` as a
    /// `docker save` archive; returns its size. `dst` is created (mode
    /// 0600) or replaced.
    pub async fn export_image(
        &self,
        image: &str,
        dst: &std::path::Path,
    ) -> Result<u64, ContainerError> {
        use std::os::unix::fs::OpenOptionsExt as _;

        use tokio::io::AsyncWriteExt as _;
        let io = |source| ContainerError::Export {
            image: image.into(),
            path: dst.to_owned(),
            source,
        };
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(dst)
            .map_err(io)?;
        let mut file = tokio::fs::File::from_std(file);
        info!(image, dst = %dst.display(), "exporting local image");
        // An archive of a large image takes longer than one API call may.
        let docker = self.docker.clone().with_timeout(EXPORT_TIMEOUT);
        let mut stream =
            docker.export_image(image, None::<bollard::query_parameters::ExportImageOptions>);
        let mut size = 0u64;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| {
                if is_not_found(&e) {
                    ContainerError::ImageMissing {
                        image: image.into(),
                    }
                } else {
                    ContainerError::api("export image", image, e)
                }
            })?;
            size += chunk.len() as u64;
            file.write_all(&chunk).await.map_err(io)?;
        }
        file.flush().await.map_err(io)?;
        Ok(size)
    }

    /// Tag local image `src` as `dst` (`repo[:tag]`, default tag `latest`).
    pub async fn tag(&self, src: &str, dst: &str) -> Result<(), ContainerError> {
        ImageRef::parse(src)?;
        let target = ImageRef::parse(dst)?;
        if target.is_digest {
            return Err(ContainerError::InvalidReference {
                reference: dst.into(),
                reason: "cannot tag with a digest",
            });
        }
        let opts = TagImageOptionsBuilder::new()
            .repo(target.repository)
            .tag(target.tag_or_latest())
            .build();
        self.docker.tag_image(src, Some(opts)).await.map_err(|e| {
            if is_not_found(&e) {
                ContainerError::ImageMissing { image: src.into() }
            } else {
                ContainerError::api("tag image", src, e)
            }
        })
    }

    /// Push local image `image` (`repo[:tag]`) to its registry.
    pub async fn push(
        &self,
        image: &str,
        auth: Option<&RegistryAuth>,
    ) -> Result<(), ContainerError> {
        let parsed = ImageRef::parse(image)?;
        if parsed.is_digest {
            return Err(ContainerError::InvalidReference {
                reference: image.into(),
                reason: "push a tag, not a digest",
            });
        }
        info!(image, "pushing image");
        let opts = PushImageOptionsBuilder::new()
            .tag(parsed.tag_or_latest())
            .build();
        let mut stream = self.docker.push_image(
            parsed.repository,
            Some(opts),
            auth.map(RegistryAuth::credentials),
        );
        while let Some(item) = stream.next().await {
            let item = item.map_err(|e| ContainerError::Push {
                image: image.into(),
                message: e.to_string(),
            })?;
            if let Some(msg) = item.error_detail.and_then(|d| d.message) {
                return Err(ContainerError::Push {
                    image: image.into(),
                    message: msg,
                });
            }
            debug!(
                image,
                status = item.status.as_deref().unwrap_or(""),
                "push progress"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |k| map.get(k).cloned()
    }

    fn names(eps: &[Endpoint]) -> Vec<String> {
        eps.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn auto_candidate_order() {
        let env = env_of(&[
            ("DOCKER_HOST", "tcp://10.0.0.1:2375"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ]);
        assert_eq!(
            names(&candidates(RuntimePreference::Auto, &env)),
            [
                "DOCKER_HOST=tcp://10.0.0.1:2375",
                "unix:///var/run/docker.sock",
                "unix:///run/user/1000/podman/podman.sock",
                "unix:///run/podman/podman.sock",
            ]
        );
    }

    #[test]
    fn preference_filters_candidates() {
        let env = env_of(&[("DOCKER_HOST", ""), ("CONTAINER_HOST", "unix:///x.sock")]);
        assert_eq!(
            names(&candidates(RuntimePreference::Docker, &env)),
            ["unix:///var/run/docker.sock"]
        );
        assert_eq!(
            names(&candidates(RuntimePreference::Podman, &env)),
            [
                "CONTAINER_HOST=unix:///x.sock",
                "unix:///run/podman/podman.sock"
            ]
        );
    }

    #[tokio::test]
    async fn no_runtime_lists_what_was_tried() {
        let env = env_of(&[("XDG_RUNTIME_DIR", "/nonexistent-kiti-test")]);
        let err = Runtime::connect_with_env(RuntimePreference::Podman, &env)
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("/nonexistent-kiti-test/podman/podman.sock"),
            "{msg}"
        );
        assert!(matches!(err, ContainerError::NoRuntime { .. }));
    }

    #[test]
    fn rootless_is_a_security_option() {
        let opts = |o: &[&str]| o.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let podman = opts(&[
            "name=seccomp,profile=default",
            "name=rootless",
            "name=selinux",
        ]);
        assert!(is_rootless(&podman));
        assert!(!is_rootless(&opts(&[
            "name=seccomp,profile=builtin",
            "name=cgroupns"
        ])));
    }

    #[test]
    fn podman_detected_from_components() {
        let v: SystemVersion = serde_json::from_value(serde_json::json!({
            "Components": [{ "Name": "Podman Engine", "Version": "5.4.0" }],
            "Version": "5.4.0"
        }))
        .unwrap();
        assert_eq!(detect_kind(&v), RuntimeKind::Podman);
        let v: SystemVersion = serde_json::from_value(serde_json::json!({
            "Components": [{ "Name": "Engine", "Version": "29.1.0" }],
            "Platform": { "Name": "Docker Engine - Community" }
        }))
        .unwrap();
        assert_eq!(detect_kind(&v), RuntimeKind::Docker);
    }

    #[test]
    fn auth_debug_redacts_password() {
        let auth = RegistryAuth::basic("admin", SecretString::from("s3cr3t-pw")).server("reg:5000");
        let dbg = format!("{auth:?}");
        assert!(!dbg.contains("s3cr3t-pw"));
        assert!(dbg.contains("admin"));
    }

    #[test]
    fn image_ids_compare_with_or_without_prefix() {
        assert!(same_image_id("sha256:abc", "abc"));
        assert!(!same_image_id("sha256:abc", "sha256:abd"));
    }

    #[test]
    fn recreate_reason_display_is_short() {
        let r = RecreateReason::SpecChanged {
            old: None,
            new: "0123456789abcdef".into(),
        };
        assert_eq!(r.to_string(), "spec changed (none → 0123456789ab)");
    }
}

// SPDX-License-Identifier: Apache-2.0
//! Declarative container description with secure defaults.
//!
//! A [`ContainerSpec`] starts locked down and every relaxation is an
//! explicit builder call:
//!
//! | aspect            | default                         | relax with                       |
//! |-------------------|---------------------------------|----------------------------------|
//! | root filesystem   | read-only                       | [`ContainerSpec::writable_rootfs`] |
//! | capabilities      | all dropped                     | [`ContainerSpec::cap_add`]       |
//! | privilege gain    | `no-new-privileges`             | —                                |
//! | privileged mode   | off                             | [`ContainerSpec::privileged_unsafe`] |
//! | published ports   | bound to `127.0.0.1`            | [`PortMapping::on`]              |
//! | bind mounts       | read-only                       | [`BindMount::read_write`]        |
//! | restart policy    | `unless-stopped`                | [`ContainerSpec::restart`]       |

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::time::Duration;

use bollard::models::{
    ContainerCreateBody, HealthConfig, HostConfig, PortBinding, RestartPolicyNameEnum,
};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::error::ContainerError;

/// Label marking a container (or network) as created by kiti.
pub const LABEL_MANAGED: &str = "dev.kiti.managed";
/// Label holding the workspace id that owns the container.
pub const LABEL_WORKSPACE: &str = "dev.kiti.workspace";
/// Label holding the SHA-256 of the canonical spec JSON.
pub const LABEL_SPEC_HASH: &str = "dev.kiti.spec-hash";
/// Prefix reserved for kiti's own labels; user labels may not use it.
pub const RESERVED_LABEL_PREFIX: &str = "dev.kiti.";

/// Bumped when the meaning of a spec field changes, so existing
/// containers are recreated with the new mapping.
const SPEC_HASH_VERSION: &str = "kiti.container.spec/v1";

/// Default tmpfs options: no executables, no setuid, bounded size.
pub const DEFAULT_TMPFS_OPTIONS: &str = "rw,noexec,nosuid,nodev,size=64m";

/// Everything needed to create one container.
///
/// Build with [`ContainerSpec::new`] and chained setters; validation happens
/// when the spec is turned into a runtime request ([`ContainerSpec::create_body`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ContainerSpec {
    name: String,
    image: String,
    workspace: String,
    cmd: Option<Vec<String>>,
    entrypoint: Option<Vec<String>>,
    user: Option<String>,
    env: Env,
    labels: BTreeMap<String, String>,
    ports: Vec<PortMapping>,
    restart: RestartPolicy,
    tmpfs: BTreeMap<String, String>,
    binds: Vec<BindMount>,
    network: Network,
    healthcheck: Option<Healthcheck>,
    memory_bytes: Option<u64>,
    cpu_millis: Option<u32>,
    cap_add: BTreeSet<String>,
    read_only_rootfs: bool,
    privileged: bool,
}

impl ContainerSpec {
    /// A locked-down spec for container `name` running `image`, owned by
    /// kiti workspace `workspace` (any stable, non-empty identifier).
    pub fn new(
        name: impl Into<String>,
        image: impl Into<String>,
        workspace: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            image: image.into(),
            workspace: workspace.into(),
            cmd: None,
            entrypoint: None,
            user: None,
            env: Env::default(),
            labels: BTreeMap::new(),
            ports: Vec::new(),
            restart: RestartPolicy::default(),
            tmpfs: BTreeMap::new(),
            binds: Vec::new(),
            network: Network::Default,
            healthcheck: None,
            memory_bytes: None,
            cpu_millis: None,
            cap_add: BTreeSet::new(),
            read_only_rootfs: true,
            privileged: false,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn image(&self) -> &str {
        &self.image
    }

    pub fn workspace(&self) -> &str {
        &self.workspace
    }

    pub fn network(&self) -> &Network {
        &self.network
    }

    /// Replace the image's `CMD`.
    #[must_use]
    pub fn cmd<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.cmd = Some(args.into_iter().map(Into::into).collect());
        self
    }

    /// Replace the image's `ENTRYPOINT`.
    #[must_use]
    pub fn entrypoint<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.entrypoint = Some(args.into_iter().map(Into::into).collect());
        self
    }

    /// Run as `user` (`uid`, `uid:gid` or a name known to the image).
    #[must_use]
    pub fn user(mut self, user: impl Into<String>) -> Self {
        self.user = Some(user.into());
        self
    }

    /// Set an environment variable. Values are never shown by `Debug` or logged.
    #[must_use]
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.0.insert(key.into(), value.into());
        self
    }

    /// Add a user label. Keys starting with [`RESERVED_LABEL_PREFIX`] are rejected.
    #[must_use]
    pub fn label(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.labels.insert(key.into(), value.into());
        self
    }

    /// Publish a port; see [`PortMapping`] for the loopback default.
    #[must_use]
    pub fn publish(mut self, port: PortMapping) -> Self {
        self.ports.push(port);
        self
    }

    #[must_use]
    pub fn restart(mut self, policy: RestartPolicy) -> Self {
        self.restart = policy;
        self
    }

    /// Mount a tmpfs at `target` with [`DEFAULT_TMPFS_OPTIONS`].
    #[must_use]
    pub fn tmpfs(self, target: impl Into<String>) -> Self {
        self.tmpfs_with(target, DEFAULT_TMPFS_OPTIONS)
    }

    /// Mount a tmpfs at `target` with explicit mount `options`
    /// (e.g. `rw,size=16m,mode=1777`).
    #[must_use]
    pub fn tmpfs_with(mut self, target: impl Into<String>, options: impl Into<String>) -> Self {
        self.tmpfs.insert(target.into(), options.into());
        self
    }

    /// Add a bind mount (read-only unless [`BindMount::read_write`]).
    #[must_use]
    pub fn bind(mut self, mount: BindMount) -> Self {
        self.binds.push(mount);
        self
    }

    /// Attach to a network. A [`Network::Named`] network is created on demand.
    #[must_use]
    pub fn network_mode(mut self, network: Network) -> Self {
        self.network = network;
        self
    }

    #[must_use]
    pub fn healthcheck(mut self, check: Healthcheck) -> Self {
        self.healthcheck = Some(check);
        self
    }

    /// Hard memory limit in bytes.
    #[must_use]
    pub fn memory_limit(mut self, bytes: u64) -> Self {
        self.memory_bytes = Some(bytes);
        self
    }

    /// CPU limit in thousandths of a CPU (`1500` = 1.5 CPUs).
    #[must_use]
    pub fn cpu_limit_millis(mut self, millis: u32) -> Self {
        self.cpu_millis = Some(millis);
        self
    }

    /// Grant one Linux capability (e.g. `NET_BIND_SERVICE`; a `CAP_` prefix
    /// and lower case are accepted). Everything else stays dropped.
    #[must_use]
    pub fn cap_add(mut self, cap: impl AsRef<str>) -> Self {
        let cap = cap.as_ref().trim().to_ascii_uppercase();
        let cap = cap.strip_prefix("CAP_").map_or(cap.clone(), str::to_owned);
        self.cap_add.insert(cap);
        self
    }

    /// Allow writes to the container's root filesystem. Prefer [`Self::tmpfs`]
    /// or a bind mount for the paths that really need to be writable.
    #[must_use]
    pub fn writable_rootfs(mut self) -> Self {
        self.read_only_rootfs = false;
        self
    }

    /// Run the container privileged (all capabilities, all devices).
    ///
    /// Only for services that genuinely need the host (e.g. DHCP/PXE on
    /// raw sockets when capabilities are not enough). Prefer [`Self::cap_add`].
    #[must_use]
    pub fn privileged_unsafe(mut self) -> Self {
        self.privileged = true;
        self
    }

    /// SHA-256 (hex) of the canonical JSON form of this spec. Stored in the
    /// [`LABEL_SPEC_HASH`] label; a different hash means "recreate".
    ///
    /// Environment values contribute to the hash so that changing one
    /// recreates the container (they are visible to anyone who can inspect
    /// the container anyway).
    pub fn spec_hash(&self) -> String {
        let json = serde_json::to_vec(self).expect("spec serialization is infallible");
        let mut h = Sha256::new();
        h.update(SPEC_HASH_VERSION.as_bytes());
        h.update([0]);
        h.update(&json);
        hex::encode(h.finalize())
    }

    /// The labels kiti puts on the container: user labels plus
    /// [`LABEL_MANAGED`], [`LABEL_WORKSPACE`] and [`LABEL_SPEC_HASH`].
    pub fn all_labels(&self) -> HashMap<String, String> {
        let mut labels: HashMap<String, String> = self
            .labels
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        labels.insert(LABEL_MANAGED.into(), "true".into());
        labels.insert(LABEL_WORKSPACE.into(), self.workspace.clone());
        labels.insert(LABEL_SPEC_HASH.into(), self.spec_hash());
        labels
    }

    /// Check the spec for mistakes the runtime would reject (or silently accept).
    pub fn validate(&self) -> Result<(), ContainerError> {
        let bad = |reason: String| ContainerError::InvalidSpec {
            name: self.name.clone(),
            reason,
        };
        if !valid_container_name(&self.name) {
            return Err(bad("names must match [a-zA-Z0-9][a-zA-Z0-9_.-]*".into()));
        }
        if self.image.trim().is_empty() || self.image.chars().any(char::is_whitespace) {
            return Err(bad(format!("invalid image reference `{}`", self.image)));
        }
        if self.workspace.trim().is_empty() {
            return Err(bad("workspace id must not be empty".into()));
        }
        for key in self.env.0.keys() {
            if key.is_empty() || key.contains('=') || key.contains('\0') {
                return Err(bad(format!("invalid environment variable name `{key}`")));
            }
        }
        for key in self.labels.keys() {
            if key.starts_with(RESERVED_LABEL_PREFIX) {
                return Err(bad(format!(
                    "label `{key}` uses the reserved `dev.kiti.` prefix"
                )));
            }
        }
        for cap in &self.cap_add {
            if cap == "ALL" {
                return Err(bad(
                    "cap_add(ALL) is not allowed; use privileged_unsafe()".into()
                ));
            }
            if cap.is_empty() || !cap.chars().all(|c| c.is_ascii_uppercase() || c == '_') {
                return Err(bad(format!("invalid capability `{cap}`")));
            }
        }
        for target in self.tmpfs.keys() {
            if !target.starts_with('/') {
                return Err(bad(format!("tmpfs target `{target}` must be absolute")));
            }
        }
        for b in &self.binds {
            b.validate().map_err(bad)?;
        }
        if matches!(self.network, Network::Host) && !self.ports.is_empty() {
            return Err(bad("ports cannot be published with host networking".into()));
        }
        if let Network::Named(n) = &self.network
            && (!valid_container_name(n) || matches!(n.as_str(), "host" | "none" | "bridge"))
        {
            return Err(bad(format!("invalid network name `{n}`")));
        }
        let mut seen = BTreeSet::new();
        for p in &self.ports {
            if p.container_port == 0 {
                return Err(bad("container port 0 is not valid".into()));
            }
            if p.host_port != 0 && !seen.insert((p.host_ip, p.host_port, p.protocol)) {
                return Err(bad(format!("host port {} published twice", p.host_port)));
            }
        }
        if let Some(hc) = &self.healthcheck {
            // `test[0]` is `CMD`/`CMD-SHELL`; a command must follow.
            if hc.test.len() < 2 || hc.test[1..].iter().all(|a| a.trim().is_empty()) {
                return Err(bad("healthcheck command is empty".into()));
            }
        }
        if self.cpu_millis == Some(0) || self.memory_bytes == Some(0) {
            return Err(bad("resource limits must be greater than zero".into()));
        }
        Ok(())
    }

    /// Validate and translate into the runtime's create request.
    pub fn create_body(&self) -> Result<ContainerCreateBody, ContainerError> {
        self.validate()?;

        let mut exposed = BTreeSet::new();
        let mut bindings: HashMap<String, Option<Vec<PortBinding>>> = HashMap::new();
        for p in &self.ports {
            let key = format!("{}/{}", p.container_port, p.protocol.as_str());
            exposed.insert(key.clone());
            let host_port = if p.host_port == 0 {
                String::new()
            } else {
                p.host_port.to_string()
            };
            bindings
                .entry(key)
                .or_insert_with(|| Some(Vec::new()))
                .get_or_insert_default()
                .push(PortBinding {
                    host_ip: Some(p.host_ip.to_string()),
                    host_port: Some(host_port),
                });
        }

        let (restart_name, max_retry) = match self.restart {
            RestartPolicy::No => (RestartPolicyNameEnum::NO, None),
            RestartPolicy::Always => (RestartPolicyNameEnum::ALWAYS, None),
            RestartPolicy::UnlessStopped => (RestartPolicyNameEnum::UNLESS_STOPPED, None),
            RestartPolicy::OnFailure { max_retries } => (
                RestartPolicyNameEnum::ON_FAILURE,
                max_retries.map(i64::from),
            ),
        };

        let host_config = HostConfig {
            readonly_rootfs: Some(self.read_only_rootfs),
            privileged: Some(self.privileged),
            cap_drop: Some(vec!["ALL".into()]),
            cap_add: (!self.cap_add.is_empty()).then(|| self.cap_add.iter().cloned().collect()),
            security_opt: Some(vec!["no-new-privileges:true".into()]),
            port_bindings: (!bindings.is_empty()).then_some(bindings),
            restart_policy: Some(bollard::models::RestartPolicy {
                name: Some(restart_name),
                maximum_retry_count: max_retry,
            }),
            tmpfs: (!self.tmpfs.is_empty()).then(|| {
                self.tmpfs
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            }),
            binds: (!self.binds.is_empty())
                .then(|| self.binds.iter().map(BindMount::to_bind_string).collect()),
            network_mode: Some(self.network.mode().to_owned()),
            memory: self
                .memory_bytes
                .map(|b| i64::try_from(b).unwrap_or(i64::MAX)),
            nano_cpus: self.cpu_millis.map(|m| i64::from(m) * 1_000_000),
            ..HostConfig::default()
        };

        Ok(ContainerCreateBody {
            image: Some(self.image.clone()),
            cmd: self.cmd.clone(),
            entrypoint: self.entrypoint.clone(),
            user: self.user.clone(),
            env: (!self.env.0.is_empty())
                .then(|| self.env.0.iter().map(|(k, v)| format!("{k}={v}")).collect()),
            labels: Some(self.all_labels()),
            exposed_ports: (!exposed.is_empty()).then(|| exposed.into_iter().collect()),
            healthcheck: self.healthcheck.as_ref().map(Healthcheck::to_config),
            host_config: Some(host_config),
            ..ContainerCreateBody::default()
        })
    }
}

/// Docker's container/network name rule: `[a-zA-Z0-9][a-zA-Z0-9_.-]*`.
pub(crate) fn valid_container_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// Environment variables; `Debug` prints names only.
#[derive(Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
struct Env(BTreeMap<String, String>);

impl fmt::Debug for Env {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(self.0.keys().map(|k| (k, "<redacted>")))
            .finish()
    }
}

/// Transport protocol of a published port.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Tcp,
    Udp,
}

impl Protocol {
    fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }
}

/// One published port. Binds to `127.0.0.1` unless [`PortMapping::on`]
/// names another address — exposing on all interfaces needs an explicit
/// `.on(Ipv4Addr::UNSPECIFIED.into())`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct PortMapping {
    host_ip: IpAddr,
    host_port: u16,
    container_port: u16,
    protocol: Protocol,
}

impl PortMapping {
    /// TCP `host_port` → `container_port` on loopback. `host_port` 0 lets
    /// the runtime pick a free port.
    pub fn tcp(host_port: u16, container_port: u16) -> Self {
        Self {
            host_ip: Ipv4Addr::LOCALHOST.into(),
            host_port,
            container_port,
            protocol: Protocol::Tcp,
        }
    }

    /// UDP `host_port` → `container_port` on loopback.
    pub fn udp(host_port: u16, container_port: u16) -> Self {
        Self {
            protocol: Protocol::Udp,
            ..Self::tcp(host_port, container_port)
        }
    }

    /// Bind on `addr` instead of loopback.
    #[must_use]
    pub fn on(mut self, addr: IpAddr) -> Self {
        self.host_ip = addr;
        self
    }
}

/// Restart policy; the default is [`RestartPolicy::UnlessStopped`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestartPolicy {
    No,
    Always,
    #[default]
    UnlessStopped,
    OnFailure {
        max_retries: Option<u32>,
    },
}

/// `SELinux` relabelling of a bind mount source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Relabel {
    /// `z`: content shared between containers.
    Shared,
    /// `Z`: content private to this container.
    Private,
}

/// A host path mounted into the container, read-only by default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BindMount {
    source: PathBuf,
    target: String,
    read_only: bool,
    relabel: Option<Relabel>,
}

impl BindMount {
    /// Mount host `source` at container `target`, read-only. Both must be absolute.
    pub fn new(source: impl Into<PathBuf>, target: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            target: target.into(),
            read_only: true,
            relabel: None,
        }
    }

    #[must_use]
    pub fn read_write(mut self) -> Self {
        self.read_only = false;
        self
    }

    /// Ask the runtime to relabel the source for `SELinux`.
    #[must_use]
    pub fn relabel(mut self, relabel: Relabel) -> Self {
        self.relabel = Some(relabel);
        self
    }

    fn validate(&self) -> Result<(), String> {
        let src = self
            .source
            .to_str()
            .ok_or("bind source is not valid UTF-8")?;
        for (what, p) in [("source", src), ("target", self.target.as_str())] {
            if !p.starts_with('/') {
                return Err(format!("bind {what} `{p}` must be absolute"));
            }
            if p.contains([':', ',', '\0']) {
                return Err(format!("bind {what} `{p}` contains `:` or `,`"));
            }
        }
        Ok(())
    }

    fn to_bind_string(&self) -> String {
        let mut opts = String::from(if self.read_only { "ro" } else { "rw" });
        match self.relabel {
            Some(Relabel::Shared) => opts.push_str(",z"),
            Some(Relabel::Private) => opts.push_str(",Z"),
            None => {}
        }
        format!("{}:{}:{opts}", self.source.display(), self.target)
    }
}

/// Network attachment.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    /// The runtime's default bridge.
    #[default]
    Default,
    /// Share the host network namespace (needed for DHCP/TFTP).
    Host,
    /// No network at all (loopback only).
    None,
    /// A user-defined bridge network, created if missing.
    Named(String),
}

impl Network {
    fn mode(&self) -> &str {
        match self {
            Self::Default => "bridge",
            Self::Host => "host",
            Self::None => "none",
            Self::Named(n) => n,
        }
    }
}

/// Container healthcheck.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Healthcheck {
    test: Vec<String>,
    interval: Duration,
    timeout: Duration,
    retries: u32,
    start_period: Duration,
}

impl Healthcheck {
    /// Run `args` directly (no shell). Defaults: every 10 s, 5 s timeout,
    /// 3 retries, no start period.
    pub fn cmd<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut test = vec!["CMD".to_owned()];
        test.extend(args.into_iter().map(Into::into));
        Self::with_test(test)
    }

    /// Run `script` with the image's `/bin/sh -c`.
    pub fn shell(script: impl Into<String>) -> Self {
        Self::with_test(vec!["CMD-SHELL".to_owned(), script.into()])
    }

    fn with_test(test: Vec<String>) -> Self {
        Self {
            test,
            interval: Duration::from_secs(10),
            timeout: Duration::from_secs(5),
            retries: 3,
            start_period: Duration::ZERO,
        }
    }

    #[must_use]
    pub fn interval(mut self, d: Duration) -> Self {
        self.interval = d;
        self
    }

    #[must_use]
    pub fn timeout(mut self, d: Duration) -> Self {
        self.timeout = d;
        self
    }

    #[must_use]
    pub fn retries(mut self, n: u32) -> Self {
        self.retries = n;
        self
    }

    #[must_use]
    pub fn start_period(mut self, d: Duration) -> Self {
        self.start_period = d;
        self
    }

    fn to_config(&self) -> HealthConfig {
        let nanos = |d: Duration| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX);
        HealthConfig {
            test: Some(self.test.clone()),
            interval: Some(nanos(self.interval)),
            timeout: Some(nanos(self.timeout)),
            retries: Some(i64::from(self.retries)),
            start_period: Some(nanos(self.start_period)),
            start_interval: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> ContainerSpec {
        ContainerSpec::new("kiti-registry", "docker.io/library/registry:2", "ws-1")
    }

    fn host(body: &ContainerCreateBody) -> &HostConfig {
        body.host_config.as_ref().unwrap()
    }

    #[test]
    fn secure_defaults() {
        let body = base().create_body().unwrap();
        let hc = host(&body);
        assert_eq!(hc.readonly_rootfs, Some(true));
        assert_eq!(hc.privileged, Some(false));
        assert_eq!(hc.cap_drop.as_deref(), Some(&["ALL".to_owned()][..]));
        assert_eq!(hc.cap_add, None);
        assert_eq!(
            hc.security_opt.as_deref(),
            Some(&["no-new-privileges:true".to_owned()][..])
        );
        let rp = hc.restart_policy.as_ref().unwrap();
        assert_eq!(rp.name, Some(RestartPolicyNameEnum::UNLESS_STOPPED));
        assert_eq!(hc.network_mode.as_deref(), Some("bridge"));
        assert_eq!(body.image.as_deref(), Some("docker.io/library/registry:2"));
    }

    #[test]
    fn managed_labels() {
        let spec = base().label("app", "registry");
        let labels = spec.create_body().unwrap().labels.unwrap();
        assert_eq!(labels[LABEL_MANAGED], "true");
        assert_eq!(labels[LABEL_WORKSPACE], "ws-1");
        assert_eq!(labels[LABEL_SPEC_HASH], spec.spec_hash());
        assert_eq!(labels["app"], "registry");
    }

    #[test]
    fn reserved_label_rejected() {
        let err = base()
            .label("dev.kiti.managed", "false")
            .create_body()
            .unwrap_err();
        assert!(matches!(err, ContainerError::InvalidSpec { .. }));
    }

    #[test]
    fn ports_default_to_loopback() {
        let body = base()
            .publish(PortMapping::tcp(5000, 5000))
            .publish(PortMapping::udp(69, 69).on(Ipv4Addr::UNSPECIFIED.into()))
            .create_body()
            .unwrap();
        let pb = host(&body).port_bindings.as_ref().unwrap();
        let tcp = pb["5000/tcp"].as_ref().unwrap();
        assert_eq!(tcp[0].host_ip.as_deref(), Some("127.0.0.1"));
        assert_eq!(tcp[0].host_port.as_deref(), Some("5000"));
        let udp = pb["69/udp"].as_ref().unwrap();
        assert_eq!(udp[0].host_ip.as_deref(), Some("0.0.0.0"));
        let mut exposed = body.exposed_ports.unwrap();
        exposed.sort();
        assert_eq!(exposed, ["5000/tcp", "69/udp"]);
    }

    #[test]
    fn host_network_rejects_ports() {
        let err = base()
            .network_mode(Network::Host)
            .publish(PortMapping::tcp(1, 1))
            .create_body()
            .unwrap_err();
        assert!(err.to_string().contains("host networking"));
    }

    #[test]
    fn relaxations_are_explicit() {
        let body = base()
            .writable_rootfs()
            .privileged_unsafe()
            .cap_add("cap_net_bind_service")
            .restart(RestartPolicy::OnFailure {
                max_retries: Some(3),
            })
            .create_body()
            .unwrap();
        let hc = host(&body);
        assert_eq!(hc.readonly_rootfs, Some(false));
        assert_eq!(hc.privileged, Some(true));
        assert_eq!(
            hc.cap_add.as_deref(),
            Some(&["NET_BIND_SERVICE".to_owned()][..])
        );
        let rp = hc.restart_policy.as_ref().unwrap();
        assert_eq!(rp.name, Some(RestartPolicyNameEnum::ON_FAILURE));
        assert_eq!(rp.maximum_retry_count, Some(3));
    }

    #[test]
    fn empty_healthcheck_rejected() {
        assert!(
            base()
                .healthcheck(Healthcheck::cmd(Vec::<String>::new()))
                .validate()
                .is_err()
        );
        assert!(
            base()
                .healthcheck(Healthcheck::shell(" "))
                .validate()
                .is_err()
        );
        assert!(
            base()
                .healthcheck(Healthcheck::shell("true"))
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn cap_add_all_rejected() {
        assert!(base().cap_add("ALL").create_body().is_err());
    }

    #[test]
    fn mounts_tmpfs_limits_and_health() {
        let body = base()
            .bind(BindMount::new("/etc/kiti/certs", "/certs"))
            .bind(
                BindMount::new("/var/lib/kiti/data", "/data")
                    .read_write()
                    .relabel(Relabel::Private),
            )
            .tmpfs("/tmp")
            .network_mode(Network::Named("kiti-net".into()))
            .memory_limit(256 << 20)
            .cpu_limit_millis(500)
            .user("1000:1000")
            .cmd(["serve", "/etc/config.yml"])
            .healthcheck(Healthcheck::cmd([
                "wget",
                "-q",
                "-O-",
                "http://127.0.0.1:5000/",
            ]))
            .create_body()
            .unwrap();
        let hc = host(&body);
        assert_eq!(
            hc.binds.as_deref().unwrap(),
            ["/etc/kiti/certs:/certs:ro", "/var/lib/kiti/data:/data:rw,Z"]
        );
        assert_eq!(hc.tmpfs.as_ref().unwrap()["/tmp"], DEFAULT_TMPFS_OPTIONS);
        assert_eq!(hc.network_mode.as_deref(), Some("kiti-net"));
        assert_eq!(hc.memory, Some(256 << 20));
        assert_eq!(hc.nano_cpus, Some(500_000_000));
        assert_eq!(body.user.as_deref(), Some("1000:1000"));
        assert_eq!(body.cmd.unwrap(), ["serve", "/etc/config.yml"]);
        let health = body.healthcheck.unwrap();
        assert_eq!(health.test.unwrap()[0], "CMD");
        assert_eq!(health.interval, Some(10_000_000_000));
        assert_eq!(health.retries, Some(3));
    }

    #[test]
    fn relative_bind_rejected() {
        assert!(
            base()
                .bind(BindMount::new("data", "/data"))
                .create_body()
                .is_err()
        );
        assert!(
            base()
                .bind(BindMount::new("/a:b", "/data"))
                .create_body()
                .is_err()
        );
    }

    #[test]
    fn invalid_names_rejected() {
        assert!(
            ContainerSpec::new("-bad", "img:1", "ws")
                .validate()
                .is_err()
        );
        assert!(ContainerSpec::new("a b", "img:1", "ws").validate().is_err());
        assert!(ContainerSpec::new("ok", "img 1", "ws").validate().is_err());
        assert!(ContainerSpec::new("ok", "img:1", " ").validate().is_err());
        assert!(
            ContainerSpec::new("ok.name_1-x", "img:1", "ws")
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn spec_hash_is_stable_and_sensitive() {
        let a = base().env("A", "1").env("B", "2").tmpfs("/tmp");
        let b = base().tmpfs("/tmp").env("B", "2").env("A", "1");
        assert_eq!(
            a.spec_hash(),
            b.spec_hash(),
            "insertion order must not matter"
        );
        assert_eq!(a.spec_hash().len(), 64);
        assert_eq!(a.spec_hash(), a.clone().spec_hash());
        assert_ne!(a.spec_hash(), a.clone().env("A", "changed").spec_hash());
        assert_ne!(
            a.spec_hash(),
            a.clone().publish(PortMapping::tcp(1, 1)).spec_hash()
        );
        assert_ne!(a.spec_hash(), a.clone().writable_rootfs().spec_hash());
        let other_ws = ContainerSpec::new("kiti-registry", "docker.io/library/registry:2", "ws-2");
        assert_ne!(base().spec_hash(), other_ws.spec_hash());
    }

    #[test]
    fn env_values_not_in_debug() {
        let spec = base().env("REGISTRY_PASSWORD", "hunter2-very-secret");
        let dbg = format!("{spec:?}");
        assert!(!dbg.contains("hunter2-very-secret"), "{dbg}");
        assert!(dbg.contains("REGISTRY_PASSWORD"));
        let body = spec.create_body().unwrap();
        assert_eq!(body.env.unwrap(), ["REGISTRY_PASSWORD=hunter2-very-secret"]);
    }
}

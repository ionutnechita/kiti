// SPDX-License-Identifier: Apache-2.0
//! Building and removing the cluster.

use std::path::{Path, PathBuf};
use std::time::Duration;

use kiti_api::v1alpha1::{Cluster, ContainerRuntime, KindCluster};
use kiti_artifact::DownloaderOptions;
use kiti_config::LoadedKit;
use kiti_container::{Runtime, RuntimeKind, RuntimePreference};
use kiti_core::Workspace;
use kiti_core::fs::{MODE_DIR_PRIVATE, MODE_SECRET, ensure_dir, write_atomic};
use kiti_day0::{HostImageSource, MirroredImage, RegistryAccess};
use kiti_exec::{Cmd, ExecError, Local, Transport};
use secrecy::ExposeSecret as _;
use serde::Serialize;

use crate::KindError;
use crate::config::kind_config;
use crate::error::io;
use crate::tool::{LOAD_BALANCER_IMAGE, LOAD_BALANCER_TAG, ensure_kind, host_images, node_image};
use kiti_day0::containerd_hosts;

/// Longest a cluster build may take, node image pull included.
const CREATE_TIMEOUT: Duration = Duration::from_mins(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BuildOutcome {
    Created,
    Unchanged,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildReport {
    pub cluster: String,
    pub outcome: BuildOutcome,
    pub kubeconfig: PathBuf,
    pub node_image: String,
    pub control_planes: u8,
    pub workers: u8,
}

/// The KIND cluster of one kit and workspace.
#[derive(Clone, Debug)]
pub struct Kind {
    ws: Workspace,
    name: String,
    spec: KindCluster,
    /// Extra `KubeletConfiguration` fields from `spec.extensions`.
    kubelet: serde_json::Map<String, serde_json::Value>,
    runtime: ContainerRuntime,
}

impl Kind {
    pub fn for_kit(loaded: &LoadedKit) -> Result<Self, KindError> {
        let Cluster::Kind(spec) = &loaded.kit.spec.cluster else {
            return Err(KindError::NotKind(loaded.kit.spec.cluster.provider_name()));
        };
        Ok(Self {
            ws: Workspace::new(&loaded.base_dir),
            name: loaded.kit.metadata.name.clone(),
            spec: spec.clone(),
            kubelet: loaded.kit.spec.extensions.kubelet_config(),
            runtime: loaded.kit.spec.host.container_runtime,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    fn dir(&self) -> PathBuf {
        self.ws.run_dir().join("kind")
    }

    fn config_path(&self) -> PathBuf {
        self.dir().join("config.yaml")
    }

    /// There from before `kind create` until it succeeded.
    fn creating_path(&self) -> PathBuf {
        self.dir().join("creating")
    }

    /// Admin kubeconfig of the cluster (mode 0600).
    pub fn kubeconfig(&self) -> PathBuf {
        self.ws.run_dir().join("kubeconfig")
    }

    async fn runtime_kind(&self) -> Result<RuntimeKind, KindError> {
        let pref = match self.runtime {
            ContainerRuntime::Auto => RuntimePreference::Auto,
            ContainerRuntime::Docker => RuntimePreference::Docker,
            ContainerRuntime::Podman => RuntimePreference::Podman,
        };
        Ok(Runtime::connect(pref).await?.kind())
    }

    async fn kind_cmd(&self, bin: &Path, args: &[&str]) -> Result<Cmd, KindError> {
        let mut argv = vec![bin.to_string_lossy().into_owned()];
        argv.extend(args.iter().map(|a| (*a).to_owned()));
        let mut cmd = Cmd::new(argv);
        if self.runtime_kind().await? == RuntimeKind::Podman {
            cmd = cmd.env("KIND_EXPERIMENTAL_PROVIDER", "podman");
        }
        Ok(cmd)
    }

    async fn exists(&self, bin: &Path) -> Result<bool, KindError> {
        let list = self.kind_cmd(bin, &["get", "clusters"]).await?;
        self.listed(&list).await
    }

    /// Whether `list` (`kind get clusters`) names the cluster.
    async fn listed(&self, list: &Cmd) -> Result<bool, KindError> {
        let out = Local::default().run(list).await?;
        Ok(out.stdout_str().lines().any(|l| l.trim() == self.name))
    }

    /// Whether the cluster that exists is the one `config` describes,
    /// built here and complete.
    fn check_existing(&self, config: &str) -> Result<(), KindError> {
        let name = || self.name.clone();
        let Ok(old) = std::fs::read_to_string(self.config_path()) else {
            return Err(KindError::Foreign(name()));
        };
        if self.creating_path().exists() {
            return Err(KindError::Interrupted(name()));
        }
        if old != config {
            return Err(KindError::ConfigChanged(name()));
        }
        Ok(())
    }

    /// Run `create` (`kind create cluster`) for `config`. The files that
    /// say the cluster is ours, and incomplete, stay when `kind` was killed
    /// and `list` still shows something of it.
    async fn create(&self, config: &str, create: &Cmd, list: &Cmd) -> Result<(), KindError> {
        // Pulling the images took a while: another workspace may have
        // created a cluster of this name.
        if self.listed(list).await? {
            return Err(KindError::Foreign(self.name.clone()));
        }
        let (config_path, creating) = (self.config_path(), self.creating_path());
        write_atomic(&creating, b"", MODE_SECRET).map_err(io(&creating))?;
        write_atomic(&config_path, config.as_bytes(), MODE_SECRET).map_err(io(&config_path))?;
        if let Err(e) = Local::default().run(create).await {
            // `kind` deletes what it made when it fails, so a cluster of this
            // name is somebody else's; killed (timeout), it leaves its own.
            let killed = matches!(
                e,
                ExecError::Timeout { .. } | ExecError::Failed { code: None, .. }
            );
            if killed && !matches!(self.listed(list).await, Ok(false)) {
                tracing::warn!(cluster = %self.name, "the cluster is incomplete: run `kiti cluster remove` before building again");
            } else {
                let _ = std::fs::remove_file(&config_path);
                let _ = std::fs::remove_file(&creating);
            }
            return Err(e.into());
        }
        std::fs::remove_file(&creating).map_err(io(&creating))
    }

    /// Point a built cluster's nodes at every registry `access` mirrors:
    /// rewrite the `certs.d` tree they mount from the host (containerd
    /// reads it on every pull, so new registries apply without a restart).
    /// `false` when the cluster was never built here.
    pub fn refresh_registry_hosts(&self, access: &RegistryAccess) -> Result<bool, KindError> {
        if !self.dir().join("certs.d").is_dir() {
            return Ok(false);
        }
        self.write_hosts(access)?;
        Ok(true)
    }

    /// Write the containerd registry configuration in place (it is bind
    /// mounted into running nodes, so the directory itself is kept).
    fn write_hosts(&self, access: &RegistryAccess) -> Result<PathBuf, KindError> {
        let root = self.dir().join("certs.d");
        ensure_dir(&root, MODE_DIR_PRIVATE).map_err(io(&root))?;
        let files = containerd_hosts(access);
        for (rel, data) in &files {
            let path = root.join(rel);
            let parent = path.parent().expect("file below root");
            ensure_dir(parent, MODE_DIR_PRIVATE).map_err(io(parent))?;
            if std::fs::read(&path).ok().as_deref() != Some(data.as_slice()) {
                write_atomic(&path, data, MODE_SECRET).map_err(io(&path))?;
            }
        }
        // Drop directories of hosts no longer configured.
        for entry in std::fs::read_dir(&root).map_err(io(&root))? {
            let entry = entry.map_err(io(&root))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !files.keys().any(|k| k.starts_with(&format!("{name}/"))) {
                let p = entry.path();
                std::fs::remove_dir_all(&p).map_err(io(&p))?;
            }
        }
        Ok(root)
    }

    /// Put every image `kind create` runs into the host store from the
    /// Day-0 registry when the store lacks it. The load balancer, which
    /// `kind` runs by tag, is also pulled by digest when the registry lacks
    /// it, then tagged, so `kind` never resolves the tag upstream.
    async fn ensure_images(&self, access: &RegistryAccess, image: &str) -> Result<(), KindError> {
        let runtime = self.runtime_kind().await?;
        let cli = match runtime {
            RuntimeKind::Docker => "docker",
            RuntimeKind::Podman => "podman",
        };
        for img in host_images(image, self.spec.control_planes) {
            let source = kiti_day0::ensure_host_image(&self.ws, runtime, access, img).await?;
            if img != LOAD_BALANCER_IMAGE {
                continue;
            }
            let by_digest = load_balancer_by_digest();
            if source == HostImageSource::Upstream {
                tracing::info!(image = %img, "pulling the KIND load balancer by digest");
                Local::default()
                    .run(&Cmd::new([cli, "pull", by_digest.as_str()]).timeout(CREATE_TIMEOUT))
                    .await?;
            }
            Local::default()
                .run(&Cmd::new([
                    cli,
                    "tag",
                    by_digest.as_str(),
                    LOAD_BALANCER_TAG,
                ]))
                .await?;
        }
        Ok(())
    }

    /// Refuse extra mounts that would expose the workspace state (keys,
    /// tokens, kubeconfigs) to the nodes: the state directory, anything
    /// below it, or any directory holding it. Symlinks are resolved.
    fn check_mounts(&self) -> Result<(), KindError> {
        let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_owned());
        let state = real(&std::path::absolute(self.ws.state_dir()).map_err(io(self.ws.root()))?);
        for m in &self.spec.extra_mounts {
            let host = real(&m.host_path);
            if host.starts_with(&state) || state.starts_with(&host) {
                return Err(KindError::MountWorkspace(m.host_path.clone()));
            }
        }
        Ok(())
    }

    /// Create the cluster, or confirm the existing one matches the kit.
    /// Nodes pull through the registry described by `access`.
    pub async fn build(&self, access: &RegistryAccess) -> Result<BuildReport, KindError> {
        let host_only = access
            .host
            .rsplit_once(':')
            .map_or(access.host.as_str(), |(h, _)| h)
            .trim_start_matches('[')
            .trim_end_matches(']');
        let loopback = host_only == "localhost"
            || host_only
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        if loopback {
            return Err(KindError::LoopbackRegistry(access.host.clone()));
        }
        self.check_mounts()?;
        let image = node_image(self.spec.version.as_deref())?;
        let bin = ensure_kind(&self.ws, &access.downloader_options()).await?;
        let dir = self.dir();
        ensure_dir(&dir, MODE_DIR_PRIVATE).map_err(io(&dir))?;
        let certs_d = self.write_hosts(access)?;
        let config = kind_config(&self.name, &self.spec, &self.kubelet, image, &certs_d)?;
        let config_path = self.config_path();
        let kubeconfig = self.kubeconfig();
        let kc = kubeconfig.to_string_lossy().into_owned();

        let outcome = if self.exists(&bin).await? {
            self.check_existing(&config)?;
            let cmd = self
                .kind_cmd(
                    &bin,
                    &[
                        "export",
                        "kubeconfig",
                        "--name",
                        &self.name,
                        "--kubeconfig",
                        &kc,
                    ],
                )
                .await?;
            Local::default().run(&cmd).await?;
            BuildOutcome::Unchanged
        } else {
            self.ensure_images(access, image).await?;
            let cp = config_path.to_string_lossy().into_owned();
            let mut cmd = self
                .kind_cmd(
                    &bin,
                    &[
                        "create",
                        "cluster",
                        "--name",
                        &self.name,
                        "--config",
                        &cp,
                        "--kubeconfig",
                        &kc,
                        "--wait",
                        "5m",
                    ],
                )
                .await?
                .timeout(CREATE_TIMEOUT);
            // `kind` hands the proxy on to the node containers.
            if let Some(p) = &access.upstream.proxy {
                for (k, v) in kiti_day0::proxy_env(p) {
                    cmd = cmd.env(k, v.expose_secret());
                }
            }
            tracing::info!(cluster = %self.name, %image, "creating KIND cluster");
            let list = self.kind_cmd(&bin, &["get", "clusters"]).await?;
            self.create(&config, &cmd, &list).await?;
            BuildOutcome::Created
        };
        std::fs::set_permissions(
            &kubeconfig,
            std::os::unix::fs::PermissionsExt::from_mode(MODE_SECRET),
        )
        .map_err(io(&kubeconfig))?;
        Ok(BuildReport {
            cluster: self.name.clone(),
            outcome,
            kubeconfig,
            node_image: image.to_owned(),
            control_planes: self.spec.control_planes.max(1),
            workers: self.spec.workers,
        })
    }

    /// Download only: the `kind` binary into the workspace and the node
    /// image (and the load balancer, with several control-plane nodes)
    /// into the Day-0 registry, which [`Kind::build`] loads it from
    /// when the host's image store lacks it, so a later build needs no
    /// internet.
    pub async fn fetch(&self, access: &RegistryAccess) -> Result<Vec<MirroredImage>, KindError> {
        let image = node_image(self.spec.version.as_deref())?;
        ensure_kind(&self.ws, &access.downloader_options()).await?;
        let client = kiti_day0::oci_client(access)?;
        let images = host_images(image, self.spec.control_planes)
            .into_iter()
            .map(str::to_owned)
            .collect();
        Ok(kiti_day0::mirror_images(&client, access, &images).await?)
    }

    /// Delete the cluster and its files. Returns whether a cluster existed.
    /// Refuses a cluster of the same name that this workspace did not create.
    /// `download` fetches the `kind` binary if the workspace lacks it.
    pub async fn remove(&self, download: &DownloaderOptions) -> Result<bool, KindError> {
        let bin = ensure_kind(&self.ws, download).await?;
        let existed = self.exists(&bin).await?;
        if existed {
            if !self.config_path().exists() {
                return Err(KindError::Foreign(self.name.clone()));
            }
            let kc = self.kubeconfig().to_string_lossy().into_owned();
            let cmd = self
                .kind_cmd(
                    &bin,
                    &[
                        "delete",
                        "cluster",
                        "--name",
                        &self.name,
                        "--kubeconfig",
                        &kc,
                    ],
                )
                .await?;
            Local::default().run(&cmd).await?;
        }
        for p in [self.kubeconfig()] {
            match std::fs::remove_file(&p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(&p)(e)),
                _ => {}
            }
        }
        let dir = self.dir();
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(io(&dir))?;
        }
        Ok(existed)
    }
}

/// The load balancer as `<repo>@<digest>`, the name it has once loaded.
fn load_balancer_by_digest() -> String {
    let (tag, digest) = LOAD_BALANCER_IMAGE
        .split_once('@')
        .expect("pinned by digest");
    let repo = tag.rsplit_once(':').map_or(tag, |(r, _)| r);
    format!("{repo}@{digest}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mounts_never_expose_the_workspace_state() {
        let d = tempfile::tempdir().unwrap();
        let data = d.path().join("data");
        std::fs::create_dir_all(d.path().join(".kiti/pki")).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let kind = |host: &Path| Kind {
            ws: Workspace::new(d.path()),
            name: "k".into(),
            spec: serde_json::from_value(serde_json::json!({
                "extraMounts": [{"hostPath": host, "containerPath": "/mnt"}],
            }))
            .unwrap(),
            kubelet: serde_json::Map::new(),
            runtime: ContainerRuntime::Auto,
        };
        kind(&data).check_mounts().unwrap();
        for bad in [
            d.path().to_owned(),
            d.path().join(".kiti"),
            d.path().join(".kiti/pki"),
            data.join(".."),
            PathBuf::from("/"),
        ] {
            assert!(
                matches!(kind(&bad).check_mounts(), Err(KindError::MountWorkspace(_))),
                "{}",
                bad.display()
            );
        }
        // A symlink to the state is resolved.
        let link = d.path().join("link");
        std::os::unix::fs::symlink(d.path().join(".kiti"), &link).unwrap();
        assert!(kind(&link).check_mounts().is_err());
    }

    #[tokio::test]
    async fn an_interrupted_create_is_not_a_finished_cluster() {
        let d = tempfile::tempdir().unwrap();
        let kind = Kind {
            ws: Workspace::new(d.path()),
            name: "k".into(),
            spec: serde_json::from_value(serde_json::json!({})).unwrap(),
            kubelet: serde_json::Map::new(),
            runtime: ContainerRuntime::Auto,
        };
        std::fs::create_dir_all(kind.dir()).unwrap();
        // Stand-ins for `kind`: its node containers are a file.
        let nodes = d.path().join("nodes");
        let sh = |script: &str| Cmd::new(["sh", "-c", script, "sh", &nodes.to_string_lossy()]);
        let list = sh("if [ -e \"$1\" ]; then echo k; fi");

        // Killed by the timeout: the nodes stay, so must kiti's files.
        let hangs = sh("touch \"$1\"; exec sleep 60").timeout(Duration::from_millis(500));
        assert!(kind.create("cfg", &hangs, &list).await.is_err());
        assert!(kind.listed(&list).await.unwrap());
        assert!(kind.config_path().exists(), "`cluster remove` needs it");
        let e = kind.check_existing("cfg").unwrap_err();
        assert!(matches!(e, KindError::Interrupted(_)), "{e}");

        // kiti itself killed while `kind` runs.
        std::fs::remove_file(&nodes).unwrap();
        let slow = sh("touch \"$1\"; exec sleep 60");
        let run = kind.create("cfg", &slow, &list);
        assert!(
            tokio::time::timeout(Duration::from_millis(500), run)
                .await
                .is_err()
        );
        let e = kind.check_existing("cfg").unwrap_err();
        assert!(matches!(e, KindError::Interrupted(_)), "{e}");

        // `kind` failed and cleaned up: forgotten.
        std::fs::remove_file(&nodes).unwrap();
        assert!(kind.create("cfg", &sh("exit 1"), &list).await.is_err());
        assert!(!kind.config_path().exists() && !kind.creating_path().exists());

        kind.create("cfg", &sh("touch \"$1\""), &list)
            .await
            .unwrap();
        kind.check_existing("cfg").unwrap();
        assert!(matches!(
            kind.check_existing("other"),
            Err(KindError::ConfigChanged(_))
        ));
        std::fs::remove_file(kind.config_path()).unwrap();
        assert!(matches!(
            kind.check_existing("cfg"),
            Err(KindError::Foreign(_))
        ));
    }

    #[tokio::test]
    async fn a_cluster_of_another_workspace_is_not_adopted() {
        let d = tempfile::tempdir().unwrap();
        let kind = Kind {
            ws: Workspace::new(d.path()),
            name: "k".into(),
            spec: serde_json::from_value(serde_json::json!({})).unwrap(),
            kubelet: serde_json::Map::new(),
            runtime: ContainerRuntime::Auto,
        };
        std::fs::create_dir_all(kind.dir()).unwrap();
        let nodes = d.path().join("nodes");
        let sh = |script: &str| Cmd::new(["sh", "-c", script, "sh", &nodes.to_string_lossy()]);
        let list = sh("if [ -e \"$1\" ]; then echo k; fi");
        // Created by someone else while `kind` starts: it refuses the name.
        let refused = sh("touch \"$1\"; exit 1");
        assert!(kind.create("cfg", &refused, &list).await.is_err());
        assert!(!kind.config_path().exists() && !kind.creating_path().exists());
        // There already: `kind` is not even run.
        let e = kind.create("cfg", &sh("exit 0"), &list).await.unwrap_err();
        assert!(matches!(e, KindError::Foreign(_)), "{e}");
        assert!(!kind.config_path().exists());
    }

    #[test]
    fn new_registries_reach_a_built_cluster() {
        let d = tempfile::tempdir().unwrap();
        let kind = Kind {
            ws: Workspace::new(d.path()),
            name: "k".into(),
            spec: serde_json::from_value(serde_json::json!({})).unwrap(),
            kubelet: serde_json::Map::new(),
            runtime: ContainerRuntime::Auto,
        };
        let mut access = RegistryAccess {
            host: "10.0.0.1:9000".into(),
            ca_pem: Some(b"PEM".to_vec()),
            credentials: kiti_registry::Credentials {
                username: "admin".into(),
                password: "pw".to_owned().into(),
            },
            backend: kiti_api::v1alpha1::RegistryBackend::Zot,
            upstream: kiti_day0::Upstream::default(),
            mirrors: std::collections::BTreeSet::new(),
            mirrors_file: None,
        };
        // Never built here: nothing to update.
        assert!(!kind.refresh_registry_hosts(&access).unwrap());
        kind.write_hosts(&access).unwrap();
        let hosts = kind.dir().join("certs.d/nvcr.io/hosts.toml");
        assert!(!hosts.exists());
        access.mirrors.insert("nvcr.io".into());
        assert!(kind.refresh_registry_hosts(&access).unwrap());
        let text = std::fs::read_to_string(&hosts).unwrap();
        assert!(text.contains("server = \"https://nvcr.io\""), "{text}");
        assert!(text.contains("10.0.0.1:9000/v2/nvcr.io"), "{text}");
    }

    #[test]
    fn load_balancer_is_named_by_digest() {
        assert_eq!(
            load_balancer_by_digest(),
            "docker.io/envoyproxy/envoy@sha256:4972515dd9a069b44beb43cebba7851596e72a8c61cd7a7c33d8f48efc5280ba"
        );
    }
}

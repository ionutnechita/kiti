// SPDX-License-Identifier: Apache-2.0
//! Building and removing the cluster.

use std::path::{Path, PathBuf};
use std::time::Duration;

use kiti_api::v1alpha1::{Cluster, ContainerRuntime, KindCluster};
use kiti_artifact::DownloaderOptions;
use kiti_config::LoadedKit;
use kiti_container::PullPolicy;
use kiti_container::{Runtime, RuntimeKind, RuntimePreference};
use kiti_core::Workspace;
use kiti_core::fs::{MODE_DIR_PRIVATE, MODE_SECRET, ensure_dir, write_atomic};
use kiti_day0::{MirroredImage, RegistryAccess};
use kiti_exec::{Cmd, Local, Transport};
use secrecy::ExposeSecret as _;
use serde::Serialize;

use crate::KindError;
use crate::config::kind_config;
use crate::error::io;
use crate::tool::{ensure_kind, node_image};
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

    /// Admin kubeconfig of the cluster (mode 0600).
    pub fn kubeconfig(&self) -> PathBuf {
        self.ws.run_dir().join("kubeconfig")
    }

    async fn kind_cmd(&self, bin: &Path, args: &[&str]) -> Result<Cmd, KindError> {
        let mut argv = vec![bin.to_string_lossy().into_owned()];
        argv.extend(args.iter().map(|a| (*a).to_owned()));
        let mut cmd = Cmd::new(argv);
        let pref = match self.runtime {
            ContainerRuntime::Auto => RuntimePreference::Auto,
            ContainerRuntime::Docker => RuntimePreference::Docker,
            ContainerRuntime::Podman => RuntimePreference::Podman,
        };
        if Runtime::connect(pref).await?.kind() == RuntimeKind::Podman {
            cmd = cmd.env("KIND_EXPERIMENTAL_PROVIDER", "podman");
        }
        Ok(cmd)
    }

    async fn exists(&self, bin: &Path) -> Result<bool, KindError> {
        let cmd = self.kind_cmd(bin, &["get", "clusters"]).await?;
        let out = Local::default().run(&cmd).await?;
        Ok(out.stdout_str().lines().any(|l| l.trim() == self.name))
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
            match std::fs::read_to_string(&config_path) {
                Ok(old) if old == config => {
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
                }
                Ok(_) => return Err(KindError::ConfigChanged(self.name.clone())),
                Err(_) => return Err(KindError::Foreign(self.name.clone())),
            }
        } else {
            write_atomic(&config_path, config.as_bytes(), MODE_SECRET).map_err(io(&config_path))?;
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
            if let Err(e) = Local::default().run(&cmd).await {
                // `kind` removes the half-built cluster; forget its config.
                let _ = std::fs::remove_file(&config_path);
                return Err(e.into());
            }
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

    /// Download only: the `kind` binary into the workspace, and the node
    /// image into the Day-0 registry and the host's image store (where
    /// `kind` takes it from), so a later [`Kind::build`] needs no internet.
    pub async fn fetch(&self, access: &RegistryAccess) -> Result<Vec<MirroredImage>, KindError> {
        let image = node_image(self.spec.version.as_deref())?;
        ensure_kind(&self.ws, &access.downloader_options()).await?;
        let client = kiti_day0::oci_client(access)?;
        let images = std::collections::BTreeSet::from([image.to_owned()]);
        let mirrored = kiti_day0::mirror_images(&client, access, &images).await?;
        let pref = match self.runtime {
            ContainerRuntime::Auto => RuntimePreference::Auto,
            ContainerRuntime::Docker => RuntimePreference::Docker,
            ContainerRuntime::Podman => RuntimePreference::Podman,
        };
        Runtime::connect(pref)
            .await?
            .ensure_image(image, PullPolicy::IfNotPresent, None)
            .await?;
        Ok(mirrored)
    }

    /// Delete the cluster and its files. Returns whether a cluster existed.
    /// Refuses a cluster of the same name that this workspace did not create.
    pub async fn remove(&self) -> Result<bool, KindError> {
        let bin = ensure_kind(&self.ws, &DownloaderOptions::default()).await?;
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

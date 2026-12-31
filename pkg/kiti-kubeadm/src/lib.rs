// SPDX-License-Identifier: Apache-2.0
//! Kubeadm clusters on the kit's nodes, installed over SSH.
//!
//! The Day-0 host downloads digest-pinned binaries (kubeadm, kubelet,
//! kubectl, containerd, runc, CNI plugins, crictl) and the CNI manifest,
//! mirrors every image into the Day-0 registry and pushes the rest over
//! SSH: nodes download nothing. `kubeadm init` and `kubeadm join` read
//! generated configuration files (0600), so join secrets never appear in
//! a command line.

mod artifacts;
mod cni;
mod release;
mod render;
mod secrets;

pub use release::kubernetes_version;

use std::collections::BTreeMap;
use std::time::Duration;

use k8s_openapi::api::core::v1::{Node as KubeNode, Secret};
use kiti_api::v1alpha1::{Cluster, KubeadmCluster, KubeadmCni, Role};
use kiti_config::LoadedKit;
use kiti_core::Workspace;
use kiti_day0::{CERTS_D, RegistryAccess, containerd_hosts, mirror_images, oci_client};
use kiti_exec::Cmd;
use kiti_kube::{ApplyOptions, KubeClient, ObjectRef, WaitOptions};
use kiti_nodes::{
    ClusterNode, ClusterOutcome, ClusterReport, JoinFile, JoinInstructions, NodeAction, NodeReport,
    NodesError, kubeconfig,
};
use kube::Api;
use kube::api::{DeleteParams, Patch, PatchParams};
use secrecy::SecretString;

use crate::release::Release;

use crate::artifacts::NodeFile;
use crate::render::{
    API_PORT, CONTAINERD_CONFIG, CRI_SOCKET, CRICTL_CONFIG, INIT_CONFIG, JOIN_CONFIG, JoinSecrets,
    KITI_DIR, KUBELET_DROPIN, KUBELET_UNIT, MODULES, MODULES_FILE, SYSCTL_FILE, SYSCTLS,
    VERSION_FILE, host_port,
};

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum KubeadmError {
    #[error("the kit's cluster provider is `{0}`, not `kubeadm`")]
    #[diagnostic(code(kiti::kubeadm::provider))]
    NotThisProvider(&'static str),

    #[error("Kubernetes `{requested}` is not pinned by kiti")]
    #[diagnostic(
        code(kiti::kubeadm::version),
        help("set `spec.cluster.version` to one of: {supported}")
    )]
    UnsupportedVersion {
        requested: String,
        supported: String,
    },

    #[error("[{node}] runs Kubernetes {installed}, the kit asks for {wanted}")]
    #[diagnostic(
        code(kiti::kubeadm::upgrade),
        help(
            "in-place upgrades are not supported: keep the installed version, or remove the node (or cluster) and build again"
        )
    )]
    VersionMismatch {
        node: String,
        installed: String,
        wanted: String,
    },

    #[error("no node has role `control-plane`")]
    #[diagnostic(code(kiti::kubeadm::control_plane))]
    NoControlPlane,

    #[error("the cluster does not exist yet")]
    #[diagnostic(
        code(kiti::kubeadm::not_created),
        help("run `kiti cluster build` first, or include the first control-plane node `{0}`")
    )]
    NotCreated(String),

    #[error("the cluster has no admin kubeconfig in this workspace")]
    #[diagnostic(
        code(kiti::kubeadm::no_kubeconfig),
        help("run `kiti cluster build` first")
    )]
    NoKubeconfig,

    #[error("refusing to remove every control-plane node")]
    #[diagnostic(
        code(kiti::kubeadm::last_control_plane),
        help("use `kiti cluster remove` without `--node` to remove the whole cluster")
    )]
    LastControlPlane,

    #[error("removing {removing} of {total} control-plane nodes at once breaks etcd quorum")]
    #[diagnostic(
        code(kiti::kubeadm::quorum),
        help("remove control-plane nodes one at a time")
    )]
    Quorum { removing: usize, total: usize },

    #[error("`spec.cluster.token` is not a bootstrap token")]
    #[diagnostic(
        code(kiti::kubeadm::token),
        help("expected `[a-z0-9]{{6}}.[a-z0-9]{{16}}`")
    )]
    BadToken,

    #[error("cluster CA: {0}")]
    #[diagnostic(code(kiti::kubeadm::ca))]
    Ca(String),

    #[error("rendering: {0}")]
    #[diagnostic(code(kiti::kubeadm::render))]
    Render(String),

    #[error("[{node}] {what} is missing")]
    #[diagnostic(code(kiti::kubeadm::missing))]
    Missing { node: String, what: &'static str },

    #[error("Kubernetes API: {0}")]
    #[diagnostic(code(kiti::kubeadm::api))]
    Api(#[source] kube::Error),

    #[error("I/O error on `{}`", path.display())]
    #[diagnostic(code(kiti::kubeadm::io))]
    Io {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("bootstrap token")]
    #[diagnostic(code(kiti::kubeadm::secret))]
    Secret(#[source] kiti_core::SecretError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Nodes(#[from] NodesError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Day0(#[from] kiti_day0::Day0Error),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Artifact(#[from] kiti_artifact::ArtifactError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Kube(#[from] kiti_kube::KubeError),
}

const ADMIN_CONF: &str = "/etc/kubernetes/admin.conf";
const KUBELET_CONF: &str = "/etc/kubernetes/kubelet.conf";
const UPLOAD_CONFIG: &str = "/etc/kiti/kubeadm/upload-certs.yaml";
/// `sudo` may reset PATH to directories without `/usr/local/bin`; kubeadm
/// looks up crictl, kubelet and runc there.
const PATH: &str = "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
const KUBEADM_TIMEOUT: Duration = Duration::from_mins(10);
/// How long kubeadm keeps uploaded control-plane certificates.
const CERTS_TTL: time::Duration = time::Duration::hours(2);

/// Files and directories kiti or kubeadm create on a node; removed on
/// uninstall.
const NODE_PATHS: &[&str] = &[
    "/etc/kubernetes",
    "/var/lib/kubelet",
    "/var/lib/etcd",
    "/etc/cni/net.d",
    "/var/lib/cni",
    "/run/flannel",
    "/var/lib/containerd",
    "/run/containerd",
    "/etc/containerd",
    KITI_DIR,
    KUBELET_UNIT,
    "/etc/systemd/system/kubelet.service.d",
    "/etc/systemd/system/containerd.service",
    CRICTL_CONFIG,
    MODULES_FILE,
    SYSCTL_FILE,
    "/usr/local/bin/kubeadm",
    "/usr/local/bin/kubelet",
    "/usr/local/bin/kubectl",
    "/usr/local/bin/containerd",
    "/usr/local/bin/containerd-shim-runc-v2",
    "/usr/local/bin/containerd-stress",
    "/usr/local/bin/ctr",
    "/usr/local/bin/crictl",
    "/usr/local/sbin/runc",
    "/opt/cni/bin",
];

fn kubeadm(args: &[&str]) -> Cmd {
    let mut argv = vec!["env", PATH, "/usr/local/bin/kubeadm"];
    argv.extend_from_slice(args);
    Cmd::new(argv).sudo(true).timeout(KUBEADM_TIMEOUT)
}

/// The Kubeadm cluster of one kit and workspace.
#[derive(Clone, Debug)]
pub struct Kubeadm {
    pub ws: Workspace,
    pub name: String,
    pub spec: KubeadmCluster,
    /// `spec.host.ntp`, configured on every node before the kubelet.
    pub ntp: Vec<String>,
    /// The kit's proxy as a systemd drop-in for containerd and the kubelet.
    pub proxy: Option<SecretString>,
}

impl Kubeadm {
    pub fn for_kit(loaded: &LoadedKit) -> Result<Self, KubeadmError> {
        let Cluster::Kubeadm(spec) = &loaded.kit.spec.cluster else {
            return Err(KubeadmError::NotThisProvider(
                loaded.kit.spec.cluster.provider_name(),
            ));
        };
        Ok(Self {
            ws: Workspace::new(&loaded.base_dir),
            name: loaded.kit.metadata.name.clone(),
            spec: render::with_extensions(spec, &loaded.kit.spec.extensions),
            ntp: loaded.kit.spec.host.ntp.clone(),
            proxy: node_proxy(loaded)?,
        })
    }

    /// Point the joined nodes among `nodes` at every registry `access`
    /// mirrors (containerd reads `certs.d` on every pull: no restart).
    /// Returns the nodes whose configuration changed.
    pub async fn refresh_registry_hosts(
        &self,
        access: &RegistryAccess,
        nodes: &[ClusterNode],
    ) -> Result<Vec<String>, KubeadmError> {
        let files = containerd_hosts(access);
        let mut changed = Vec::new();
        for n in nodes {
            let r = &n.remote;
            if !r.exists(KUBELET_CONF).await? {
                continue;
            }
            let mut any = false;
            for (rel, data) in &files {
                any |= r.write(&format!("{CERTS_D}/{rel}"), data, 0o600).await?;
            }
            if any {
                changed.push(n.node.name.clone());
            }
        }
        Ok(changed)
    }

    fn report(
        &self,
        outcome: ClusterOutcome,
        version: &str,
        nodes: Vec<NodeReport>,
    ) -> ClusterReport {
        let kc = kubeconfig::path(&self.ws);
        ClusterReport {
            cluster: self.name.clone(),
            provider: "kubeadm".into(),
            outcome,
            version: version.to_owned(),
            kubeconfig: (outcome != ClusterOutcome::Removed && kc.exists()).then_some(kc),
            nodes,
        }
    }

    /// Download only: mirror the release's (and the CNI's) images into the
    /// Day-0 registry and cache the node files for every architecture, so
    /// a later [`Kubeadm::build`] needs no internet.
    pub async fn fetch(
        &self,
        access: &RegistryAccess,
    ) -> Result<Vec<kiti_day0::MirroredImage>, KubeadmError> {
        let release = release::release(self.spec.version.as_deref())?;
        let download = access.downloader_options();
        let mut images = release.images();
        if self.spec.cni == KubeadmCni::Flannel {
            let text = artifacts::fetch_text(
                &self.ws,
                &cni::flannel_url(),
                cni::FLANNEL_MANIFEST_SHA,
                &download,
            )
            .await?;
            let objs = cni::flannel_objects(&text, &self.spec.network.pod_cidr)?;
            images.extend(cni::images(&objs));
        }
        let mirrored = mirror_images(&oci_client(access)?, access, &images).await?;
        for arch in [kiti_nodes::Arch::Amd64, kiti_nodes::Arch::Arm64] {
            artifacts::node_files(&self.ws, release, arch, &download).await?;
        }
        Ok(mirrored)
    }

    /// Bring the cluster to the kit: create it on the first control-plane
    /// node, join every other node, store the admin kubeconfig. With
    /// `only` non-empty, only those nodes are installed or joined.
    pub async fn build(
        &self,
        access: &RegistryAccess,
        nodes: &[ClusterNode],
        only: &[String],
    ) -> Result<ClusterReport, KubeadmError> {
        let release = release::release(self.spec.version.as_deref())?;
        let cps: Vec<&ClusterNode> = nodes
            .iter()
            .filter(|n| n.node.has_role(Role::ControlPlane))
            .collect();
        let first = *cps.first().ok_or(KubeadmError::NoControlPlane)?;
        // Control planes first, each group in kit order.
        let mut targets: Vec<&ClusterNode> = nodes
            .iter()
            .filter(|n| only.is_empty() || only.contains(&n.node.name))
            .collect();
        targets.sort_by_key(|n| !n.node.has_role(Role::ControlPlane));

        let mut primary = None;
        for cp in &cps {
            if cp.remote.exists(ADMIN_CONF).await? {
                primary = Some(*cp);
                break;
            }
        }
        if primary.is_none() && !targets.iter().any(|t| t.node.name == first.node.name) {
            return Err(KubeadmError::NotCreated(first.node.name.clone()));
        }
        for t in &targets {
            if let Some(v) = t.remote.read(VERSION_FILE).await? {
                let installed = String::from_utf8_lossy(&v).trim().to_owned();
                if installed != release.version {
                    return Err(KubeadmError::VersionMismatch {
                        node: t.node.name.clone(),
                        installed,
                        wanted: release.version.to_owned(),
                    });
                }
            }
        }

        // Day-0 side: images and the CNI manifest.
        let mut images = release.images();
        let flannel = match self.spec.cni {
            KubeadmCni::Flannel => {
                let text = artifacts::fetch_text(
                    &self.ws,
                    &cni::flannel_url(),
                    cni::FLANNEL_MANIFEST_SHA,
                    &access.downloader_options(),
                )
                .await?;
                let objs = cni::flannel_objects(&text, &self.spec.network.pod_cidr)?;
                images.extend(cni::images(&objs));
                Some(objs)
            }
            KubeadmCni::None => None,
        };
        let oci = oci_client(access)?;
        mirror_images(&oci, access, &images).await?;
        let secrets = secrets::join_secrets(&self.ws, self.spec.token.as_ref(), self.ws.root())?;

        // Node preparation.
        let mut files: BTreeMap<&'static str, Vec<NodeFile>> = BTreeMap::new();
        let mut actions: BTreeMap<String, NodeAction> = BTreeMap::new();
        for t in &targets {
            let arch = t.remote.arch().await?;
            if !files.contains_key(arch.as_str()) {
                let f =
                    artifacts::node_files(&self.ws, release, arch, &access.downloader_options())
                        .await?;
                files.insert(arch.as_str(), f);
            }
            kiti_nodes::system::configure_ntp(&t.remote, &self.ntp).await?;
            if self.spec.disable_swap {
                kiti_nodes::system::disable_swap(&t.remote).await?;
            }
            let restarted = prepare(
                t,
                release,
                access,
                &files[arch.as_str()],
                self.proxy.as_ref(),
            )
            .await?;
            actions.insert(
                t.node.name.clone(),
                if restarted {
                    NodeAction::Reconfigured
                } else {
                    NodeAction::Unchanged
                },
            );
        }

        // Create the cluster.
        let mut created = false;
        let primary = if let Some(p) = primary {
            p
        } else {
            self.init(first, release, &cps, &secrets).await?;
            actions.insert(first.node.name.clone(), NodeAction::Initialized);
            created = true;
            first
        };

        let admin =
            primary
                .remote
                .read(ADMIN_CONF)
                .await?
                .ok_or_else(|| KubeadmError::Missing {
                    node: primary.node.name.clone(),
                    what: ADMIN_CONF,
                })?;
        let endpoint = self
            .spec
            .control_plane_endpoint
            .unwrap_or(first.node.address);
        let server = format!("https://{}", host_port(endpoint, API_PORT));
        let kc_path = kubeconfig::path(&self.ws);
        kubeconfig::store(&kc_path, &kubeconfig::rewrite(&admin, &server, &self.name)?)?;
        let kube = KubeClient::from_kubeconfig_file(&kc_path, None).await?;
        if let Some(objs) = flannel {
            kube.apply(objs, &ApplyOptions::default()).await?;
        }

        // Join the others.
        let mut to_join = Vec::new();
        for t in &targets {
            if t.node.name != primary.node.name && !t.remote.exists(KUBELET_CONF).await? {
                to_join.push(*t);
            }
        }
        if !to_join.is_empty() {
            refresh_token(&kube, &secrets).await?;
            let ca_hash = secrets::ca_cert_hash(&admin)?;
            if to_join.iter().any(|n| n.node.has_role(Role::ControlPlane)) {
                upload_certs(primary, release, &secrets).await?;
            }
            let api = host_port(endpoint, API_PORT);
            for n in &to_join {
                self.join(n, release, &api, &ca_hash, &secrets).await?;
                actions.insert(n.node.name.clone(), NodeAction::Joined);
            }
        }

        if self.spec.cni != KubeadmCni::None {
            let wait = WaitOptions::with_timeout(Duration::from_mins(10));
            kube.wait_nodes_ready(&wait).await?;
            let coredns = ObjectRef::new("apps/v1", "Deployment", Some("kube-system"), "coredns");
            kube.wait_ready(&[coredns], &wait).await?;
        }
        label_nodes(&kube, &targets).await?;

        let outcome = if created {
            ClusterOutcome::Created
        } else if actions.values().any(|a| *a != NodeAction::Unchanged) {
            ClusterOutcome::Changed
        } else {
            ClusterOutcome::Unchanged
        };
        let reports = node_reports(nodes, &actions);
        Ok(self.report(outcome, release.version, reports))
    }

    /// What a node kiti does not install (another architecture, a machine
    /// prepared by hand) needs to join: a fresh bootstrap token valid for
    /// `ttl`, the CA pin, and containerd's configuration with the Day-0
    /// registry mirrors. The node must run containerd and this release's
    /// kubeadm and kubelet.
    ///
    /// With `control_planes` (the kit's control-plane nodes, connected) it
    /// joins as a control plane: the cluster certificates are uploaded
    /// again on the first control plane that runs, encrypted with a fresh
    /// certificate key, which `kubeadm join --control-plane` gets. They
    /// stay downloadable for two hours, so the instructions expire then at
    /// the latest.
    pub async fn join_command(
        &self,
        access: &RegistryAccess,
        node_name: Option<&str>,
        ttl: Duration,
        control_planes: Option<&[ClusterNode]>,
    ) -> Result<JoinInstructions, KubeadmError> {
        let release = release::release(self.spec.version.as_deref())?;
        let kc_path = kubeconfig::path(&self.ws);
        let admin = match std::fs::read(&kc_path) {
            Ok(a) => a,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(KubeadmError::NoKubeconfig);
            }
            Err(source) => {
                return Err(KubeadmError::Io {
                    path: kc_path,
                    source,
                });
            }
        };
        let ca_hash = secrets::ca_cert_hash(&admin)?;
        let doc: serde_norway::Value =
            serde_norway::from_slice(&admin).map_err(|e| KubeadmError::Ca(e.to_string()))?;
        let api = doc["clusters"][0]["cluster"]["server"]
            .as_str()
            .and_then(|s| s.strip_prefix("https://"))
            .ok_or_else(|| KubeadmError::Ca("no https server in the kubeconfig".into()))?
            .trim_end_matches('/')
            .to_owned();
        let kube = KubeClient::from_kubeconfig_file(&kc_path, None).await?;
        let token = secrets::new_token();
        kiti_core::redact::register(&SecretString::from(token.clone()));
        let mut ttl =
            time::Duration::try_from(ttl).map_err(|e| KubeadmError::Render(e.to_string()))?;
        let certificate_key = match control_planes {
            None => None,
            Some(cps) => {
                let mut primary = None;
                for cp in cps {
                    if cp.remote.exists(ADMIN_CONF).await? {
                        primary = Some(cp);
                        break;
                    }
                }
                let primary = primary.ok_or_else(|| {
                    KubeadmError::NotCreated(
                        cps.first().map(|c| c.node.name.clone()).unwrap_or_default(),
                    )
                })?;
                let key = secrets::new_certificate_key();
                kiti_core::redact::register(&SecretString::from(key.clone()));
                let secrets = JoinSecrets {
                    token: token.clone(),
                    certificate_key: key.clone(),
                };
                tracing::info!(node = %primary.node.name, "uploading the control-plane certificates");
                upload_certs(primary, release, &secrets).await?;
                ttl = ttl.min(CERTS_TTL);
                Some(key)
            }
        };
        let expires = apply_token(&kube, &token, ttl).await?;
        let mut j = join_instructions(
            &release.pause_image(),
            access,
            &api,
            &token,
            &ca_hash,
            &JoinNode {
                name: node_name,
                certificate_key: certificate_key.as_deref(),
                ignore_preflight_errors: &self.spec.ignore_preflight_errors,
            },
        );
        release.version.clone_into(&mut j.version);
        j.expires = Some(expires);
        Ok(j)
    }

    async fn init(
        &self,
        node: &ClusterNode,
        release: &Release,
        cps: &[&ClusterNode],
        secrets: &JoinSecrets,
    ) -> Result<(), KubeadmError> {
        let cp_nodes: Vec<_> = cps.iter().map(|c| &c.node).collect();
        let cfg = render::init_config(&self.spec, release.version, &node.node, &cp_nodes, secrets)?;
        node.remote
            .write(INIT_CONFIG, cfg.as_bytes(), 0o600)
            .await?;
        tracing::info!(node = %node.node.name, version = release.version, "kubeadm init");
        let r = node
            .remote
            .exec(kubeadm(&[
                "init",
                "--config",
                INIT_CONFIG,
                "--upload-certs",
                "--skip-token-print",
                "--skip-certificate-key-print",
            ]))
            .await;
        // The file holds the join secrets; kubeadm keeps what it needs.
        node.remote.remove(&[INIT_CONFIG]).await?;
        if let Err(e) = r {
            reset_after_failure(node).await;
            return Err(e.into());
        }
        node.remote
            .write(VERSION_FILE, release.version.as_bytes(), 0o644)
            .await?;
        Ok(())
    }

    async fn join(
        &self,
        node: &ClusterNode,
        release: &Release,
        api_server: &str,
        ca_hash: &str,
        secrets: &JoinSecrets,
    ) -> Result<(), KubeadmError> {
        let cfg = render::join_config(&self.spec, &node.node, api_server, ca_hash, secrets)?;
        node.remote
            .write(JOIN_CONFIG, cfg.as_bytes(), 0o600)
            .await?;
        tracing::info!(node = %node.node.name, "kubeadm join");
        let r = node
            .remote
            .exec(kubeadm(&["join", "--config", JOIN_CONFIG]))
            .await;
        node.remote.remove(&[JOIN_CONFIG]).await?;
        if let Err(e) = r {
            reset_after_failure(node).await;
            return Err(e.into());
        }
        node.remote
            .write(VERSION_FILE, release.version.as_bytes(), 0o644)
            .await?;
        Ok(())
    }

    /// Drain and delete `names` from the cluster, then uninstall them.
    pub async fn remove_nodes(
        &self,
        nodes: &[ClusterNode],
        names: &[String],
    ) -> Result<ClusterReport, KubeadmError> {
        let release = release::release(self.spec.version.as_deref())?;
        let total = nodes
            .iter()
            .filter(|n| n.node.has_role(Role::ControlPlane))
            .count();
        let mut doomed: Vec<&ClusterNode> = nodes
            .iter()
            .filter(|n| names.contains(&n.node.name))
            .collect();
        let removing = doomed
            .iter()
            .filter(|n| n.node.has_role(Role::ControlPlane))
            .count();
        if removing > 0 && removing >= total {
            return Err(KubeadmError::LastControlPlane);
        }
        if removing * 2 > total {
            return Err(KubeadmError::Quorum { removing, total });
        }
        doomed.sort_by_key(|n| n.node.has_role(Role::ControlPlane));

        let kc_path = kubeconfig::path(&self.ws);
        let kube = if kc_path.exists() {
            Some(KubeClient::from_kubeconfig_file(&kc_path, None).await?)
        } else {
            tracing::warn!("no kubeconfig: Node objects are left to the cluster");
            None
        };
        let mut actions = BTreeMap::new();
        for n in &doomed {
            let api: Option<Api<KubeNode>> = kube.as_ref().map(|k| Api::all(k.client().clone()));
            if let Some(api) = &api {
                let cordon = serde_json::json!({"spec": {"unschedulable": true}});
                match api
                    .patch(
                        &n.node.name,
                        &PatchParams::default(),
                        &Patch::Merge(&cordon),
                    )
                    .await
                {
                    Ok(_) => tracing::info!(node = %n.node.name, "cordoned"),
                    Err(e) => tracing::warn!(node = %n.node.name, error = %e, "cordon failed"),
                }
            }
            let touched = uninstall(n).await?;
            if let Some(api) = &api {
                match api.delete(&n.node.name, &DeleteParams::default()).await {
                    Ok(_) => tracing::info!(node = %n.node.name, "Node deleted"),
                    Err(kube::Error::Api(e)) if e.code == 404 => {}
                    Err(e) => return Err(KubeadmError::Api(e)),
                }
            }
            actions.insert(
                n.node.name.clone(),
                if touched {
                    NodeAction::Removed
                } else {
                    NodeAction::Skipped
                },
            );
        }
        let reports = node_reports(nodes, &actions);
        Ok(self.report(ClusterOutcome::Changed, release.version, reports))
    }

    /// Uninstall the cluster from every node.
    pub async fn remove(&self, nodes: &[ClusterNode]) -> Result<ClusterReport, KubeadmError> {
        let version = release::release(self.spec.version.as_deref()).map_or_else(
            |_| self.spec.version.clone().unwrap_or_default(),
            |r| r.version.to_owned(),
        );
        // Workers first, then control planes in reverse kit order.
        let mut order: Vec<&ClusterNode> = nodes
            .iter()
            .filter(|n| !n.node.has_role(Role::ControlPlane))
            .collect();
        order.extend(
            nodes
                .iter()
                .rev()
                .filter(|n| n.node.has_role(Role::ControlPlane)),
        );
        let mut actions = BTreeMap::new();
        for n in order {
            let touched = uninstall(n).await?;
            actions.insert(
                n.node.name.clone(),
                if touched {
                    NodeAction::Removed
                } else {
                    NodeAction::Skipped
                },
            );
        }
        let kc = kubeconfig::path(&self.ws);
        match std::fs::remove_file(&kc) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => return Err(KubeadmError::Io { path: kc, source }),
        }
        secrets::forget(&self.ws)?;
        let reports = node_reports(nodes, &actions);
        Ok(self.report(ClusterOutcome::Removed, &version, reports))
    }
}

fn node_reports(nodes: &[ClusterNode], actions: &BTreeMap<String, NodeAction>) -> Vec<NodeReport> {
    nodes
        .iter()
        .map(|n| NodeReport {
            name: n.node.name.clone(),
            roles: n.node.roles.iter().copied().collect(),
            action: actions
                .get(&n.node.name)
                .copied()
                .unwrap_or(NodeAction::Skipped),
        })
        .collect()
}

/// Install binaries, runtime and kubelet configuration on one node.
/// Returns whether a running service of a node already in the cluster had
/// to be restarted.
async fn prepare(
    n: &ClusterNode,
    release: &Release,
    access: &RegistryAccess,
    files: &[NodeFile],
    proxy: Option<&SecretString>,
) -> Result<bool, KubeadmError> {
    let r = &n.remote;
    let joined = r.exists(KUBELET_CONF).await?;
    let mut containerd_changed = false;
    let mut kubelet_changed = false;
    let mut units_changed = false;
    for f in files {
        if r.upload(&f.local, &f.digest, &f.remote, f.mode).await? {
            tracing::debug!(node = %n.node.name, path = %f.remote, "uploaded");
            if f.remote.contains("containerd") || f.remote.ends_with("/runc") {
                containerd_changed = true;
            }
            if f.remote.ends_with("/kubelet") {
                kubelet_changed = true;
            }
            if f.remote.ends_with(".service") {
                units_changed = true;
            }
        }
    }
    containerd_changed |= r
        .write(
            CONTAINERD_CONFIG,
            render::containerd_config(&release.pause_image()).as_bytes(),
            0o644,
        )
        .await?;
    // containerd re-reads certs.d on every pull: no restart needed.
    for (rel, data) in containerd_hosts(access) {
        r.write(&format!("{CERTS_D}/{rel}"), &data, 0o600).await?;
    }
    r.write(CRICTL_CONFIG, render::crictl_config().as_bytes(), 0o644)
        .await?;
    for (path, text) in [
        (KUBELET_UNIT, render::KUBELET_UNIT_TEXT),
        (KUBELET_DROPIN, render::KUBELET_DROPIN_TEXT),
    ] {
        if r.write(path, text.as_bytes(), 0o644).await? {
            units_changed = true;
            kubelet_changed = true;
        }
    }
    if units_changed {
        r.systemctl(&["daemon-reload"]).await?;
    }
    if kiti_nodes::system::configure_proxy(r, proxy, &["containerd", "kubelet"]).await? {
        containerd_changed = true;
        kubelet_changed = true;
    }
    kernel(n).await?;

    let mut restarted = false;
    if !r.is_active("containerd").await? {
        r.systemctl(&["enable", "--now", "containerd"]).await?;
    } else if containerd_changed {
        r.systemctl(&["restart", "containerd"]).await?;
        restarted = joined;
    }
    if !r
        .probe(["systemctl", "is-enabled", "--quiet", "kubelet"])
        .await?
    {
        r.systemctl(&["enable", "kubelet"]).await?;
    }
    if joined && kubelet_changed {
        r.systemctl(&["restart", "kubelet"]).await?;
        restarted = true;
    }
    Ok(restarted)
}

/// `spec.host.proxy` rendered for the nodes (no-proxy list with the Day-0
/// host and registry once `kiti init` ran).
fn node_proxy(loaded: &LoadedKit) -> Result<Option<SecretString>, KubeadmError> {
    let ws = Workspace::new(&loaded.base_dir);
    let state = kiti_day0::Day0State::load(&ws.run_dir())?;
    let proxy = kiti_day0::resolve_proxy(
        loaded,
        state.as_ref().map(|s| s.host_address),
        state.as_ref().map(|s| s.registry.as_str()),
    )?;
    Ok(proxy.map(|p| kiti_day0::node_proxy_files(&p).systemd_dropin))
}

/// Kernel modules and sysctls, persisted and applied unless already in
/// effect (container test nodes share the host kernel).
async fn kernel(n: &ClusterNode) -> Result<(), KubeadmError> {
    let r = &n.remote;
    r.write(MODULES_FILE, render::modules_file().as_bytes(), 0o644)
        .await?;
    for m in MODULES {
        if !r.exists(&format!("/sys/module/{m}")).await? {
            r.run(["modprobe", "--", m]).await?;
        }
    }
    r.write(SYSCTL_FILE, render::sysctl_file().as_bytes(), 0o644)
        .await?;
    for (k, v) in SYSCTLS {
        let path = format!("/proc/sys/{}", k.replace('.', "/"));
        let cur = r.read(&path).await?.unwrap_or_default();
        if String::from_utf8_lossy(&cur).trim() != *v {
            r.run(["sysctl", "-w", &format!("{k}={v}")]).await?;
        }
    }
    Ok(())
}

/// Re-upload the control-plane certificates (encrypted with the
/// certificate key, valid two hours) for joining control planes.
async fn upload_certs(
    primary: &ClusterNode,
    release: &Release,
    secrets: &JoinSecrets,
) -> Result<(), KubeadmError> {
    let cfg = render::upload_certs_config(&primary.node, release.version, secrets)?;
    let r = &primary.remote;
    r.write(UPLOAD_CONFIG, cfg.as_bytes(), 0o600).await?;
    let res = r
        .exec(kubeadm(&[
            "init",
            "phase",
            "upload-certs",
            "--upload-certs",
            "--config",
            UPLOAD_CONFIG,
            "--skip-certificate-key-print",
        ]))
        .await;
    r.remove(&[UPLOAD_CONFIG]).await?;
    res?;
    Ok(())
}

/// (Re)create the bootstrap token, valid for one hour from now.
async fn refresh_token(kube: &KubeClient, secrets: &JoinSecrets) -> Result<(), KubeadmError> {
    apply_token(kube, &secrets.token, time::Duration::hours(1))
        .await
        .map(drop)
}

/// Create or renew bootstrap token `token`, valid for `ttl` from now.
/// Returns its expiry (RFC 3339).
async fn apply_token(
    kube: &KubeClient,
    token: &str,
    ttl: time::Duration,
) -> Result<String, KubeadmError> {
    let exp = (time::OffsetDateTime::now_utc() + ttl)
        .replace_nanosecond(0)
        .unwrap_or_else(|_| time::OffsetDateTime::now_utc())
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|e| KubeadmError::Render(e.to_string()))?;
    let obj = secrets::bootstrap_secret(token, &exp);
    let name = obj["metadata"]["name"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let api: Api<Secret> = Api::namespaced(kube.client().clone(), "kube-system");
    api.patch(
        &name,
        &PatchParams::apply(kiti_kube::FIELD_MANAGER).force(),
        &Patch::Apply(&obj),
    )
    .await
    .map_err(KubeadmError::Api)?;
    Ok(exp)
}

/// The joining node of [`join_instructions`]: its name (`None`: its host
/// name), the certificate key when it joins as a control plane, and the
/// kit's `ignorePreflightErrors`.
struct JoinNode<'a> {
    name: Option<&'a str>,
    certificate_key: Option<&'a str>,
    ignore_preflight_errors: &'a [String],
}

/// [`JoinInstructions`] of a node joining through `api` (`host:port`)
/// with bootstrap `token`, pinning the cluster CA by `ca_hash`; with
/// `certificate_key`, as a control plane (`version` and `expires` left
/// for the caller).
fn join_instructions(
    pause_image: &str,
    access: &RegistryAccess,
    api: &str,
    token: &str,
    ca_hash: &str,
    node: &JoinNode<'_>,
) -> JoinInstructions {
    let file = |path: &str, mode: &str, content: String| JoinFile {
        path: path.to_owned(),
        mode: mode.to_owned(),
        content,
    };
    let mut files = vec![
        file(MODULES_FILE, "0644", render::modules_file()),
        file(SYSCTL_FILE, "0644", render::sysctl_file()),
        file(
            CONTAINERD_CONFIG,
            "0644",
            render::containerd_config(pause_image),
        ),
    ];
    for (rel, data) in containerd_hosts(access) {
        files.push(file(
            &format!("{CERTS_D}/{rel}"),
            "0600",
            String::from_utf8_lossy(&data).into_owned(),
        ));
    }
    let argv = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let mut join = argv(&[
        "kubeadm",
        "join",
        api,
        "--token",
        token,
        "--discovery-token-ca-cert-hash",
        ca_hash,
        "--cri-socket",
        CRI_SOCKET,
    ]);
    if let Some(n) = node.name {
        join.extend(argv(&["--node-name", n]));
    }
    if let Some(k) = node.certificate_key {
        join.extend(argv(&["--control-plane", "--certificate-key", k]));
    }
    if !node.ignore_preflight_errors.is_empty() {
        join.push(format!(
            "--ignore-preflight-errors={}",
            node.ignore_preflight_errors.join(",")
        ));
    }
    let mut commands = MODULES
        .iter()
        .map(|m| argv(&["modprobe", m]))
        .collect::<Vec<_>>();
    commands.extend([
        argv(&["sysctl", "--system"]),
        argv(&["systemctl", "restart", "containerd"]),
        argv(&["systemctl", "enable", "kubelet"]),
        join,
    ]);
    JoinInstructions {
        provider: "kubeadm".into(),
        version: String::new(),
        files,
        commands,
        expires: None,
        control_plane: node.certificate_key.is_some(),
        warnings: Vec::new(),
    }
}

/// The kit's `labels` of each node, merged into its Node object.
async fn label_nodes(kube: &KubeClient, targets: &[&ClusterNode]) -> Result<(), KubeadmError> {
    let api: Api<KubeNode> = Api::all(kube.client().clone());
    for t in targets.iter().filter(|t| !t.node.labels.is_empty()) {
        let patch = serde_json::json!({"metadata": {"labels": t.node.labels}});
        api.patch(&t.node.name, &PatchParams::default(), &Patch::Merge(&patch))
            .await
            .map_err(KubeadmError::Api)?;
    }
    Ok(())
}

/// Best effort after a failed `kubeadm init`/`join`, so the next build
/// starts clean.
async fn reset_after_failure(n: &ClusterNode) {
    tracing::warn!(node = %n.node.name, "kubeadm failed: resetting the node");
    if let Err(e) = n
        .remote
        .exec(kubeadm(&["reset", "-f", "--cri-socket", CRI_SOCKET]))
        .await
    {
        tracing::warn!(node = %n.node.name, error = %e, "kubeadm reset failed");
    }
}

/// Unmount what pods and the runtime left mounted below these trees. The
/// script is constant; nothing is interpolated.
const UNMOUNT: &str = r#"awk '$2 ~ "^(/var/lib/kubelet|/var/lib/containerd|/run/containerd|/run/netns)(/|$)" {print $2}' /proc/mounts | sort -r | xargs -r -n1 umount -l"#;

/// `kubeadm reset`, stop the services, remove every file kiti or kubeadm
/// created. Returns `false` when nothing was installed.
async fn uninstall(n: &ClusterNode) -> Result<bool, KubeadmError> {
    let r = &n.remote;
    let mut installed = false;
    for p in [
        "/usr/local/bin/kubeadm",
        "/etc/kubernetes",
        KITI_DIR,
        "/usr/local/bin/containerd",
    ] {
        installed |= r.exists(p).await?;
    }
    if !installed {
        return Ok(false);
    }
    tracing::info!(node = %n.node.name, "uninstalling kubeadm node");
    if r.exists("/usr/local/bin/kubeadm").await?
        && let Err(e) = r
            .exec(kubeadm(&["reset", "-f", "--cri-socket", CRI_SOCKET]))
            .await
    {
        tracing::warn!(node = %n.node.name, error = %e, "kubeadm reset failed; cleaning up anyway");
    }
    for unit in ["kubelet", "containerd"] {
        // Absent units are fine.
        r.probe(["systemctl", "disable", "--now", unit]).await?;
    }
    r.probe(["pkill", "-f", "/usr/local/bin/containerd-shim-runc-v2"])
        .await?;
    r.probe(["sh", "-c", UNMOUNT]).await?;
    for link in ["cni0", "flannel.1"] {
        if r.exists(&format!("/sys/class/net/{link}")).await? {
            r.probe(["ip", "link", "delete", link]).await?;
        }
    }
    r.remove(NODE_PATHS).await?;
    r.systemctl(&["daemon-reload"]).await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_instructions_for_a_manual_worker() {
        let access = RegistryAccess {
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
        let j = join_instructions(
            "registry.k8s.io/pause:3.10",
            &access,
            "10.0.0.10:6443",
            "abcdef.0123456789abcdef",
            "sha256:00",
            &JoinNode {
                name: Some("arm-1"),
                certificate_key: None,
                ignore_preflight_errors: &[],
            },
        );
        let join = j.commands.last().unwrap();
        assert_eq!(
            join,
            &[
                "kubeadm",
                "join",
                "10.0.0.10:6443",
                "--token",
                "abcdef.0123456789abcdef",
                "--discovery-token-ca-cert-hash",
                "sha256:00",
                "--cri-socket",
                CRI_SOCKET,
                "--node-name",
                "arm-1",
            ]
        );
        let paths: Vec<&str> = j.files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&CONTAINERD_CONFIG));
        assert!(paths.contains(&"/etc/containerd/certs.d/docker.io/hosts.toml"));
        assert!(paths.contains(&"/etc/containerd/certs.d/10.0.0.1:9000/ca.crt"));
        // The registry login is only in 0600 files.
        for f in &j.files {
            if f.content.contains("Authorization") {
                assert_eq!(f.mode, "0600", "{}", f.path);
            }
        }
        assert!(format!("{j:?}").contains("redacted"));
        assert!(secrets::is_token(&secrets::new_token()));
        assert!(!j.control_plane);

        let key = secrets::new_certificate_key();
        assert_eq!(key.len(), 64);
        assert_ne!(key, secrets::new_certificate_key());
        let cp = join_instructions(
            "registry.k8s.io/pause:3.10",
            &access,
            "10.0.0.10:6443",
            "abcdef.0123456789abcdef",
            "sha256:00",
            &JoinNode {
                name: None,
                certificate_key: Some(&key),
                ignore_preflight_errors: &["Swap".to_owned(), "SystemVerification".to_owned()],
            },
        );
        assert!(cp.control_plane);
        assert_eq!(
            cp.commands.last().unwrap()[9..],
            [
                "--control-plane",
                "--certificate-key",
                key.as_str(),
                "--ignore-preflight-errors=Swap,SystemVerification"
            ]
        );
        assert!(cp.script().contains("as a control-plane node"));
        assert!(!format!("{cp:?}").contains(&key));
    }
}

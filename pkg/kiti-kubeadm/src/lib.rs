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
mod etcd;
#[cfg(test)]
mod fake;
mod release;
mod render;
mod secrets;
mod snapshot;

pub use release::kubernetes_version;
pub use snapshot::restart_kubelets;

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
    NodesError, PendingRestart, kubeconfig,
};
use kube::Api;
use kube::api::{DeleteParams, Patch, PatchParams};
use secrecy::SecretString;

use crate::release::Release;

use crate::artifacts::NodeFile;
use crate::render::{
    API_PORT, CONTAINERD_CONFIG, CRI_SOCKET, CRICTL_CONFIG, INIT_CONFIG, JOIN_CONFIG, JoinSecrets,
    KITI_DIR, KUBELET_DROPIN, KUBELET_UNIT, MODULES, MODULES_FILE, RESTART_FILE, STARTED_FILE,
    SYSCTL_FILE, SYSCTLS, VERSION_FILE, host_port,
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

    #[error(
        "[{node}] an earlier `kubeadm init` or `join` was interrupted; the node may be half set up"
    )]
    #[diagnostic(
        code(kiti::kubeadm::interrupted),
        help(
            "kiti does not reset a node that may be a cluster member. Run `kiti cluster remove --node {node}` (without `--node` when no other control plane runs) and build again. If the node does work, delete `/etc/kiti/kubeadm/started` on it instead"
        )
    )]
    Interrupted { node: String },

    #[error("[{node}] `kubeadm` is still running")]
    #[diagnostic(
        code(kiti::kubeadm::running),
        help("an interrupted build left it running: wait until it ends, then try again")
    )]
    StillRunning { node: String },

    #[error(
        "[{node}] a restore was interrupted here: the control plane's manifests are in `/etc/kubernetes/kiti-restore`"
    )]
    #[diagnostic(
        code(kiti::kubeadm::restore_interrupted),
        help(
            "the control plane is stopped: run the same `kiti cluster restore` again to finish it, or follow \"Undoing a restore\" in doc/clusters.md. That directory holds the manifests it needs to start again: delete it only if all four are in `/etc/kubernetes/manifests` too and the control plane runs"
        )
    )]
    RestoreInterrupted { node: String },

    #[error(
        "[{node}] cannot tell whether `kubeadm` is running: `pgrep` ended with status {status}"
    )]
    #[diagnostic(
        code(kiti::kubeadm::process_check),
        help("kiti needs `pgrep` (procps) on the node; check it with `sudo pgrep -x kubeadm`")
    )]
    ProcessCheck { node: String, status: String },

    #[error("[{node}] runs parts of a control plane but has no `/etc/kubernetes/kubelet.conf`")]
    #[diagnostic(
        code(kiti::kubeadm::no_kubelet_conf),
        help(
            "it may be a cluster member, so kiti neither joins nor resets it: restore the file, or remove the node with `kiti cluster remove --node {node}` and build again"
        )
    )]
    NoKubeletConf { node: String },

    #[error("[{node}] holds etcd data in `/var/lib/etcd`, but nothing else of a cluster")]
    #[diagnostic(
        code(kiti::kubeadm::etcd_data),
        help(
            "it may be the last copy of a cluster's state, so kiti leaves it alone: if nobody needs it, delete `/var/lib/etcd/member` on the node and try again"
        )
    )]
    EtcdData { node: String },

    #[error("[{node}] has `/etc/kubernetes/admin.conf`, but nothing else of a cluster")]
    #[diagnostic(
        code(kiti::kubeadm::admin_conf_only),
        help(
            "delete the file if someone put it there. If a `kubeadm init` or `join` stopped early, clean up with `kiti cluster remove --node {node}` (without `--node` when no other control plane runs)"
        )
    )]
    AdminConfOnly { node: String },

    #[error(
        "[{node}] belongs to a cluster, but no control-plane node has `/etc/kubernetes/admin.conf`"
    )]
    #[diagnostic(
        code(kiti::kubeadm::no_admin_conf),
        help(
            "creating a cluster now could destroy that one: restore the file on a control-plane node, or remove the cluster with `kiti cluster remove`"
        )
    )]
    NoAdminConf { node: String },

    #[error("the cluster has no admin kubeconfig in this workspace")]
    #[diagnostic(
        code(kiti::kubeadm::no_kubeconfig),
        help("run `kiti cluster build` first")
    )]
    NoKubeconfig,

    #[error("refusing to remove every control-plane node still in the cluster")]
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

    #[error(
        "without `{node}`, only {healthy} of {voters} etcd members would be healthy: the cluster would stop. Not healthy: {sick}"
    )]
    #[diagnostic(
        code(kiti::kubeadm::etcd_health),
        help(
            "bring these members back first; for one that is gone for good, follow \"A control plane that is gone for good\" in doc/clusters.md: remove its etcd member, then its Node, then its entry in the kit"
        )
    )]
    EtcdHealth {
        node: String,
        healthy: usize,
        voters: usize,
        sick: String,
    },

    #[error("[{node}] cannot tell what removing a control plane does to etcd: {reason}")]
    #[diagnostic(
        code(kiti::kubeadm::etcd_unclear),
        help(
            "nothing was deleted from the node to remove; etcd must run and have a quorum on a control plane that stays. If the reason is that the node runs an etcd cluster of its own, and nobody needs that cluster, run `kubeadm reset -f` on the node and repeat the command"
        )
    )]
    EtcdUnclear { node: String, reason: String },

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
    Snapshot(#[from] kiti_nodes::SnapshotError),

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
/// The static pod of a control plane's etcd member; kubeadm writes it once
/// the member was added.
const ETCD_MANIFEST: &str = "/etc/kubernetes/manifests/etcd.yaml";
/// The data of a control plane's etcd member.
const ETCD_DATA: &str = "/var/lib/etcd/member";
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

        let Survey {
            primary,
            fresh,
            leftovers,
        } = survey(&cps, &targets).await?;
        for n in &cps {
            if snapshot::parked(&n.remote).await? {
                let node = n.node.name.clone();
                return Err(KubeadmError::RestoreInterrupted { node });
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
            if leftovers.contains(&t.node.name) {
                tracing::warn!(node = %t.node.name, "an earlier build was interrupted: resetting the node");
                reset(t).await?;
            }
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
        // By what the survey saw: a missing file alone does not make a node new.
        let to_join: Vec<&ClusterNode> = targets
            .iter()
            .copied()
            .filter(|t| fresh.contains(&t.node.name) && t.node.name != primary.node.name)
            .collect();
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
                    if state(cp).await? == State::Member && cp.remote.present(ADMIN_CONF).await? {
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
        tracing::info!(node = %node.node.name, version = release.version, "kubeadm init");
        let args = [
            "init",
            "--config",
            INIT_CONFIG,
            "--upload-certs",
            "--skip-token-print",
            "--skip-certificate-key-print",
        ];
        enter(node, release, INIT_CONFIG, &cfg, &args).await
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
        tracing::info!(node = %node.node.name, "kubeadm join");
        let args = ["join", "--config", JOIN_CONFIG];
        enter(node, release, JOIN_CONFIG, &cfg, &args).await
    }

    /// Drain and delete `names` from the cluster, then uninstall them.
    pub async fn remove_nodes(
        &self,
        nodes: &[ClusterNode],
        names: &[String],
    ) -> Result<ClusterReport, KubeadmError> {
        let release = release::release(self.spec.version.as_deref())?;
        let mut doomed: Vec<&ClusterNode> = nodes
            .iter()
            .filter(|n| names.contains(&n.node.name))
            .collect();
        for n in &doomed {
            if kubeadm_runs(n).await? {
                return Err(KubeadmError::StillRunning {
                    node: n.node.name.clone(),
                });
            }
        }
        // The cluster's data may only be in `before-restore-*` now.
        for n in &doomed {
            if snapshot::parked(&n.remote).await? {
                let node = n.node.name.clone();
                return Err(KubeadmError::RestoreInterrupted { node });
            }
        }
        // The kit may list nodes removed earlier, and not list members that
        // still exist: ask the nodes, and etcd.
        let mut etcd = EtcdRemoval::plan(nodes, &doomed).await?;
        doomed.sort_by_key(|n| {
            (
                n.node.has_role(Role::ControlPlane),
                etcd.is_healthy(&n.node.name),
            )
        });

        let kc_path = kubeconfig::path(&self.ws);
        let kube = if kc_path.exists() {
            Some(KubeClient::from_kubeconfig_file(&kc_path, None).await?)
        } else {
            tracing::warn!("no kubeconfig: Node objects are left to the cluster");
            None
        };
        let mut actions = BTreeMap::new();
        let mut changed = false;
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
            // Its data goes only once etcd no longer counts on it.
            changed |= etcd.leave(n).await?;
            let touched = uninstall(n).await?;
            changed |= touched;
            if let Some(api) = &api {
                match api.delete(&n.node.name, &DeleteParams::default()).await {
                    Ok(_) => {
                        changed = true;
                        tracing::info!(node = %n.node.name, "Node deleted");
                    }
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
        let outcome = if changed {
            ClusterOutcome::Changed
        } else {
            ClusterOutcome::Unchanged
        };
        Ok(self.report(outcome, release.version, reports))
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
        let mut changed = false;
        for n in order {
            let touched = uninstall(n).await?;
            changed |= touched;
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
            Ok(()) => changed = true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => return Err(KubeadmError::Io { path: kc, source }),
        }
        changed |= secrets::forget(&self.ws)?;
        let reports = node_reports(nodes, &actions);
        let outcome = if changed {
            ClusterOutcome::Removed
        } else {
            ClusterOutcome::Unchanged
        };
        Ok(self.report(outcome, &version, reports))
    }
}

/// What a node holds of the cluster's etcd.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct EtcdFiles {
    /// Its data or its static pod: the node may be a member.
    any: bool,
    /// Both: it may be asked.
    complete: bool,
}

async fn etcd_files(n: &ClusterNode) -> Result<EtcdFiles, KubeadmError> {
    let manifest = n.remote.present(ETCD_MANIFEST).await?;
    let data = n.remote.present(ETCD_DATA).await?;
    Ok(EtcdFiles {
        any: manifest || data,
        complete: manifest && data,
    })
}

fn refuse(r: etcd::Refusal) -> KubeadmError {
    match r {
        etcd::Refusal::Last => KubeadmError::LastControlPlane,
        etcd::Refusal::TooMany { removing, total } => KubeadmError::Quorum { removing, total },
        etcd::Refusal::Quorum {
            member,
            healthy,
            voters,
            sick,
        } => KubeadmError::EtcdHealth {
            node: member,
            healthy,
            voters,
            sick: sick.join(", "),
        },
    }
}

/// Taking nodes out of etcd before they are wiped.
#[derive(Debug, Default)]
struct EtcdRemoval<'a> {
    /// Control planes that stay and can be asked.
    staying: Vec<&'a ClusterNode>,
    /// The members to remove, by node, and whether they are healthy voters.
    members: BTreeMap<String, (u64, bool)>,
}

impl<'a> EtcdRemoval<'a> {
    /// Refuses, before anything changes, when etcd would not survive losing
    /// `doomed` or gives no clear answer.
    async fn plan(nodes: &'a [ClusterNode], doomed: &[&ClusterNode]) -> Result<Self, KubeadmError> {
        let goes = |n: &ClusterNode| doomed.iter().any(|d| d.node.name == n.node.name);
        let mut staying = Vec::new();
        let mut holding = Vec::new();
        for n in nodes {
            let files = etcd_files(n).await?;
            if goes(n) {
                if files.any {
                    holding.push(n);
                }
            } else if files.complete {
                staying.push(n);
            }
        }
        let holds = |n: &ClusterNode| holding.iter().any(|h| h.node.name == n.node.name);
        let candidates: Vec<&&ClusterNode> = doomed
            .iter()
            .filter(|n| holds(n) || n.node.has_role(Role::ControlPlane))
            .collect();
        if candidates.is_empty() || (staying.is_empty() && holding.is_empty()) {
            return Ok(Self::default());
        }
        let view = match etcd::ask(&staying).await {
            Ok((_, v)) => v,
            Err(e) if holding.is_empty() => {
                tracing::warn!(error = %e, "nothing of etcd is on the nodes to remove, but etcd may still list them");
                return Ok(Self::default());
            }
            Err(e) => return Err(e),
        };
        let mut members = BTreeMap::new();
        for n in candidates {
            let manifest = n.remote.read(ETCD_MANIFEST).await?.unwrap_or_default();
            let manifest = String::from_utf8_lossy(&manifest);
            let mut names = vec![n.node.name.as_str()];
            names.extend(etcd::manifest_name(&manifest));
            let unclear = |reason| KubeadmError::EtcdUnclear {
                node: n.node.name.clone(),
                reason,
            };
            match view.find(&names, n.node.address).map_err(unclear)? {
                Some(id) => {
                    members.insert(n.node.name.clone(), (id, view.healthy.contains(&id)));
                }
                // Removed earlier, unless it runs: then it is a member of
                // something the staying nodes do not know.
                None if holds(n) && etcd::view(&n.remote).await.is_ok() => {
                    return Err(unclear(
                        "its etcd runs, but is no member of the cluster of the nodes that stay"
                            .into(),
                    ));
                }
                None => {}
            }
        }
        // Dead members first: that only helps the quorum.
        let mut ids: Vec<(bool, u64)> = members.values().map(|(id, well)| (*well, *id)).collect();
        ids.sort_unstable();
        let ids: Vec<u64> = ids.into_iter().map(|(_, id)| id).collect();
        view.check_removal(&ids).map_err(refuse)?;
        Ok(Self { staying, members })
    }

    fn is_healthy(&self, node: &str) -> bool {
        self.members.get(node).is_some_and(|(_, well)| *well)
    }

    /// Remove `n` from etcd, if it is a member, after a fresh look at the
    /// others.
    async fn leave(&mut self, n: &ClusterNode) -> Result<bool, KubeadmError> {
        let Some((id, _)) = self.members.remove(&n.node.name) else {
            return Ok(false);
        };
        let (via, view) = etcd::ask(&self.staying).await?;
        if !view.members.iter().any(|m| m.id == id) {
            return Ok(false);
        }
        view.check_removal(&[id]).map_err(refuse)?;
        tracing::info!(node = %n.node.name, via = %via.node.name, "removing the etcd member");
        etcd::remove(&via.remote, id).await?;
        Ok(true)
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
    let mut pending = PendingRestart::load(r, RESTART_FILE).await?;
    // An interrupted run does not say which service it was about: both.
    let mut containerd_changed = pending.needed();
    let mut kubelet_changed = pending.needed();
    let mut units_changed = pending.needed();
    for f in files {
        let containerd = f.remote.contains("containerd") || f.remote.ends_with("/runc");
        let kubelet = f.remote.ends_with("/kubelet");
        let unit = f.remote.ends_with(".service");
        let uploaded = if containerd || kubelet || unit {
            pending
                .upload(&f.local, &f.digest, &f.remote, f.mode)
                .await?
        } else {
            r.upload(&f.local, &f.digest, &f.remote, f.mode).await?
        };
        if uploaded {
            tracing::debug!(node = %n.node.name, path = %f.remote, "uploaded");
            containerd_changed |= containerd;
            kubelet_changed |= kubelet;
            units_changed |= unit;
        }
    }
    containerd_changed |= pending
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
        if pending.write(path, text.as_bytes(), 0o644).await? {
            units_changed = true;
            kubelet_changed = true;
        }
    }
    if units_changed {
        r.systemctl(&["daemon-reload"]).await?;
    }
    if pending
        .configure_proxy(proxy, &["containerd", "kubelet"])
        .await?
    {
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
    pending.done().await?;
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

/// Run `kubeadm init`/`join` (`args`) with the configuration `cfg` at
/// `path`. [`STARTED_FILE`] stays on the node unless it succeeds or the
/// node is reset.
async fn enter(
    n: &ClusterNode,
    release: &Release,
    path: &str,
    cfg: &str,
    args: &[&str],
) -> Result<(), KubeadmError> {
    let r = &n.remote;
    r.remove(&[VERSION_FILE]).await?;
    r.write(STARTED_FILE, b"", 0o644).await?;
    r.write(path, cfg.as_bytes(), 0o600).await?;
    let res = r.exec(kubeadm(args)).await;
    // The file holds the join secrets; kubeadm keeps what it needs.
    let cleaned = r.remove(&[path]).await;
    if let Err(e) = res {
        // Without an exit code (connection lost, timeout) kubeadm may still
        // be running or have succeeded: the next build looks again.
        if matches!(
            e,
            NodesError::Exec(kiti_exec::ExecError::Failed { code: Some(_), .. })
        ) {
            tracing::warn!(node = %n.node.name, "kubeadm failed: resetting the node");
            if let Err(e) = reset(n).await {
                tracing::warn!(node = %n.node.name, error = %e, "kubeadm reset failed");
            }
        }
        return Err(e.into());
    }
    r.write(VERSION_FILE, release.version.as_bytes(), 0o644)
        .await?;
    r.remove(&[STARTED_FILE]).await?;
    cleaned?;
    Ok(())
}

/// `kubeadm reset` after an `init`/`join` that did not finish, so the next
/// one starts clean.
async fn reset(n: &ClusterNode) -> Result<(), KubeadmError> {
    let r = &n.remote;
    r.exec(kubeadm(&["reset", "-f", "--cri-socket", CRI_SOCKET]))
        .await?;
    r.remove(&[STARTED_FILE]).await?;
    Ok(())
}

/// How far a node is into the cluster.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Nothing of a cluster is on it.
    Out,
    /// kiti's `init`/`join` was interrupted before the node could become a
    /// member: safe to reset.
    Leftover,
    /// Interrupted later: it may be a member, or not.
    Interrupted,
    /// kubeadm still runs on it.
    Running,
    /// etcd's static pod, but no kubelet kubeconfig.
    NoKubeletConf,
    /// Only etcd's data.
    EtcdData,
    /// Only the admin kubeconfig.
    AdminConfOnly,
    /// A member: kiti saw kubeadm succeed, or did not run it (a node
    /// joined by hand).
    Member,
}

/// What is on a node.
#[derive(Clone, Copy, Debug, Default)]
#[expect(clippy::struct_excessive_bools, reason = "one per file")]
struct Traces {
    /// kiti ran kubeadm and did not see it succeed.
    started: bool,
    kubelet_conf: bool,
    etcd_manifest: bool,
    etcd_data: bool,
    /// On a control plane; kubeadm writes it before the others.
    admin_conf: bool,
}

fn classify(t: Traces) -> State {
    match t {
        Traces {
            started: true,
            kubelet_conf: false,
            etcd_manifest: false,
            etcd_data: false,
            ..
        } => State::Leftover,
        Traces { started: true, .. } => State::Interrupted,
        Traces {
            kubelet_conf: true, ..
        } => State::Member,
        Traces {
            etcd_manifest: true,
            ..
        } => State::NoKubeletConf,
        Traces {
            etcd_data: true, ..
        } => State::EtcdData,
        Traces {
            admin_conf: true, ..
        } => State::AdminConfOnly,
        _ => State::Out,
    }
}

/// Whether kubeadm runs on `n`. `pgrep` exits 1 when nothing matches, and
/// above when it could not look.
async fn kubeadm_runs(n: &ClusterNode) -> Result<bool, KubeadmError> {
    let out = n
        .remote
        .run(["sh", "-c", "pgrep -x kubeadm >/dev/null; echo $?"])
        .await?
        .stdout_str();
    match out.trim() {
        "0" => Ok(true),
        "1" => Ok(false),
        status => Err(KubeadmError::ProcessCheck {
            node: n.node.name.clone(),
            status: status.to_owned(),
        }),
    }
}

async fn state(n: &ClusterNode) -> Result<State, KubeadmError> {
    let r = &n.remote;
    let started = r.present(STARTED_FILE).await? && !r.present(VERSION_FILE).await?;
    if started && kubeadm_runs(n).await? {
        return Ok(State::Running);
    }
    Ok(classify(Traces {
        started,
        kubelet_conf: r.present(KUBELET_CONF).await?,
        etcd_manifest: r.present(ETCD_MANIFEST).await?,
        etcd_data: r.present(ETCD_DATA).await?,
        admin_conf: n.node.has_role(Role::ControlPlane) && r.present(ADMIN_CONF).await?,
    }))
}

/// What [`Kubeadm::build`] finds on the nodes.
#[derive(Debug)]
struct Survey<'a> {
    /// The control plane new nodes join through; `None`: no cluster yet.
    primary: Option<&'a ClusterNode>,
    /// Nodes that are in no cluster: to be initialised or joined.
    fresh: Vec<String>,
    /// Those of them to reset before anything else ([`State::Leftover`]).
    leftovers: Vec<String>,
}

/// Look at the control planes and the targets, changing nothing. Fails
/// when a target's state does not allow building on it, or a control
/// plane's leaves open whether there is a cluster.
async fn survey<'a>(
    cps: &[&'a ClusterNode],
    targets: &[&'a ClusterNode],
) -> Result<Survey<'a>, KubeadmError> {
    let mut primary = None;
    let mut unclear = None;
    let mut fresh = Vec::new();
    let mut leftovers = Vec::new();
    let others = targets
        .iter()
        .filter(|t| !cps.iter().any(|c| c.node.name == t.node.name));
    for n in cps.iter().chain(others) {
        let node = n.node.name.clone();
        let problem = match state(n).await? {
            State::Out => {
                fresh.push(node);
                continue;
            }
            State::Leftover => {
                fresh.push(node.clone());
                leftovers.push(node);
                continue;
            }
            State::Member if !cps.iter().any(|c| c.node.name == node) => continue,
            State::Member => {
                if n.remote.present(ADMIN_CONF).await? {
                    primary.get_or_insert(*n);
                } else {
                    unclear.get_or_insert(KubeadmError::NoAdminConf { node });
                }
                continue;
            }
            State::Interrupted => KubeadmError::Interrupted { node },
            State::Running => KubeadmError::StillRunning { node },
            State::NoKubeletConf => KubeadmError::NoKubeletConf { node },
            State::EtcdData => KubeadmError::EtcdData { node },
            State::AdminConfOnly => KubeadmError::AdminConfOnly { node },
        };
        if targets.iter().any(|t| t.node.name == n.node.name) {
            return Err(problem);
        }
        unclear.get_or_insert(problem);
    }
    match (primary, unclear) {
        (None, Some(e)) => Err(e),
        _ => Ok(Survey {
            primary,
            fresh,
            leftovers,
        }),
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
pub(crate) mod tests {
    use std::sync::Arc;

    use crate::fake::{Etcd, Fake, FakeMember, etcd};

    use super::*;

    pub(crate) fn cluster(ws: &std::path::Path) -> Kubeadm {
        Kubeadm {
            ws: Workspace::new(ws),
            name: "k".into(),
            spec: serde_json::from_value(serde_json::json!({})).unwrap(),
            ntp: Vec::new(),
            proxy: None,
        }
    }

    const CONTROL_PLANE: [&str; 4] = [ADMIN_CONF, KUBELET_CONF, ETCD_MANIFEST, ETCD_DATA];

    fn control_plane() -> Arc<Fake> {
        Fake::with(&CONTROL_PLANE)
    }

    /// Control planes `cp-1`… of one cluster with these members.
    pub(crate) fn control_planes(members: &Etcd) -> Vec<Arc<Fake>> {
        let ids: Vec<u64> = members.lock().unwrap().iter().map(|m| m.id).collect();
        ids.into_iter()
            .map(|id| {
                let f = Fake {
                    etcd: Some((Arc::clone(members), id)),
                    ..Fake::default()
                };
                for p in CONTROL_PLANE {
                    f.touch(p);
                }
                Arc::new(f)
            })
            .collect()
    }

    pub(crate) fn as_nodes(fakes: &[Arc<Fake>]) -> Vec<ClusterNode> {
        fakes
            .iter()
            .enumerate()
            .map(|(i, f)| f.node(&format!("cp-{}", i + 1), Role::ControlPlane))
            .collect()
    }

    pub(crate) fn set(members: &Etcd, id: u64, change: impl Fn(&mut FakeMember)) {
        change(
            members
                .lock()
                .unwrap()
                .iter_mut()
                .find(|m| m.id == id)
                .unwrap(),
        );
    }

    #[tokio::test]
    async fn removing_nothing_changes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let k = cluster(d.path());
        let f = Arc::new(Fake::default());
        let nodes = [f.node("w-1", Role::Worker)];
        let r = k.remove_nodes(&nodes, &["w-1".into()]).await.unwrap();
        assert_eq!(r.outcome, ClusterOutcome::Unchanged);
        let r = k.remove(&nodes).await.unwrap();
        assert_eq!(r.outcome, ClusterOutcome::Unchanged);
        f.touch(CONTAINERD_CONFIG);
        f.touch("/usr/local/bin/containerd");
        let r = k.remove_nodes(&nodes, &["w-1".into()]).await.unwrap();
        assert_eq!(r.outcome, ClusterOutcome::Changed);
        f.touch("/usr/local/bin/containerd");
        let r = k.remove(&nodes).await.unwrap();
        assert_eq!(r.outcome, ClusterOutcome::Removed);
    }

    #[tokio::test]
    async fn serial_removals_keep_the_last_live_control_plane() {
        let d = tempfile::tempdir().unwrap();
        let k = cluster(d.path());
        let members = etcd(3);
        let fakes = control_planes(&members);
        // The kit lists all three all along.
        let nodes = as_nodes(&fakes);
        k.remove_nodes(&nodes, &["cp-2".into()]).await.unwrap();
        k.remove_nodes(&nodes, &["cp-3".into()]).await.unwrap();
        assert!(!fakes[1].has(ETCD_DATA) && !fakes[2].has(ETCD_DATA));
        assert_eq!(members.lock().unwrap().len(), 1);
        let e = k.remove_nodes(&nodes, &["cp-1".into()]).await.unwrap_err();
        assert!(matches!(e, KubeadmError::LastControlPlane), "{e}");
        assert!(fakes[0].has(ETCD_DATA));
        // Asked for together, too: the others are gone.
        let e = k
            .remove_nodes(&nodes, &["cp-1".into(), "cp-2".into()])
            .await
            .unwrap_err();
        assert!(matches!(e, KubeadmError::LastControlPlane), "{e}");
    }

    #[tokio::test]
    async fn a_learner_is_no_survivor() {
        let d = tempfile::tempdir().unwrap();
        let k = cluster(d.path());
        let members = etcd(2);
        // cp-2's join stopped before its member got a vote.
        set(&members, 2, |m| m.learner = true);
        let fakes = control_planes(&members);
        let nodes = as_nodes(&fakes);
        assert!(k.remove_nodes(&nodes, &["cp-1".into()]).await.is_err());
        assert!(fakes[0].has(ETCD_DATA));
        k.remove_nodes(&nodes, &["cp-2".into()]).await.unwrap();
        assert_eq!(members.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_dead_member_the_kit_dropped_still_counts() {
        let d = tempfile::tempdir().unwrap();
        let k = cluster(d.path());
        let members = etcd(3);
        set(&members, 3, |m| m.healthy = false);
        let fakes = control_planes(&members);
        let nodes = as_nodes(&fakes[..2]);
        let e = k.remove_nodes(&nodes, &["cp-2".into()]).await.unwrap_err();
        assert!(
            matches!(&e, KubeadmError::EtcdHealth { healthy: 1, voters: 2, sick, .. } if sick == "cp-3"),
            "{e}"
        );
        assert!(fakes[1].has(ETCD_DATA));
        assert_eq!(members.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn data_stays_when_the_member_cannot_be_removed() {
        let d = tempfile::tempdir().unwrap();
        let k = cluster(d.path());
        let members = etcd(3);
        let fakes = control_planes(&members);
        let nodes = as_nodes(&fakes);
        *fakes[0].fail_on.lock().unwrap() = Some("member remove".into());
        let e = k.remove_nodes(&nodes, &["cp-2".into()]).await.unwrap_err();
        assert!(matches!(e, KubeadmError::EtcdUnclear { .. }), "{e}");
        assert!(fakes[1].has(ETCD_DATA));
        // Without any answer, nothing is touched either.
        for f in &fakes {
            *f.fail_on.lock().unwrap() = Some("member list".into());
        }
        assert!(k.remove_nodes(&nodes, &["cp-2".into()]).await.is_err());
        assert!(fakes[1].has(ETCD_DATA));
        // Interrupted after the member was removed: finished by a rerun.
        *fakes[0].fail_on.lock().unwrap() = None;
        members.lock().unwrap().retain(|m| m.id != 2);
        k.remove_nodes(&nodes, &["cp-2".into()]).await.unwrap();
        assert!(!fakes[1].has(ETCD_DATA));
    }

    #[tokio::test]
    async fn a_member_of_another_cluster_is_not_wiped() {
        let d = tempfile::tempdir().unwrap();
        let k = cluster(d.path());
        let ours = control_planes(&etcd(1)).remove(0);
        let other = etcd(2);
        other.lock().unwrap().remove(0);
        let theirs = control_planes(&other).remove(0);
        let nodes = [
            ours.node("cp-1", Role::ControlPlane),
            theirs.node("cp-2", Role::ControlPlane),
        ];
        let e = k.remove_nodes(&nodes, &["cp-2".into()]).await.unwrap_err();
        assert!(matches!(e, KubeadmError::EtcdUnclear { .. }), "{e}");
        assert!(theirs.has(ETCD_DATA));
    }

    #[tokio::test]
    async fn a_node_that_never_joined_can_be_removed() {
        let d = tempfile::tempdir().unwrap();
        let k = cluster(d.path());
        let only = control_planes(&etcd(1)).remove(0);
        // Prepared, but `kubeadm join` never ran.
        let fresh = Fake::with(&[CONTAINERD_CONFIG, "/usr/local/bin/containerd"]);
        let nodes = [
            only.node("cp-1", Role::ControlPlane),
            fresh.node("cp-2", Role::ControlPlane),
        ];
        k.remove_nodes(&nodes, &["cp-2".into()]).await.unwrap();
        assert!(!fresh.has(CONTAINERD_CONFIG));
        assert!(only.has(ETCD_DATA));
    }

    #[tokio::test]
    async fn an_unclear_control_plane_stops_the_removal() {
        let d = tempfile::tempdir().unwrap();
        let k = cluster(d.path());
        let going = control_plane();
        let mute = Arc::new(Fake {
            no_sudo: true,
            ..Fake::default()
        });
        let nodes = [
            going.node("cp-1", Role::ControlPlane),
            mute.node("cp-2", Role::ControlPlane),
        ];
        assert!(k.remove_nodes(&nodes, &["cp-1".into()]).await.is_err());
        assert!(going.has(ETCD_DATA));
    }

    pub(crate) fn access() -> RegistryAccess {
        RegistryAccess {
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
        }
    }

    #[tokio::test]
    async fn an_interrupted_restart_is_made_up_for() {
        let f = control_plane();
        f.active.lock().unwrap().insert("containerd".into());
        let n = f.node("cp-1", Role::ControlPlane);
        let access = access();
        let run = || prepare(&n, release(), &access, &[], None);
        assert!(run().await.unwrap());
        assert!(!run().await.unwrap());
        f.log.lock().unwrap().clear();

        // containerd's configuration is written, then the connection drops.
        f.files.lock().unwrap().remove(CONTAINERD_CONFIG);
        *f.drop_on.lock().unwrap() = Some("restart containerd".into());
        assert!(run().await.is_err());
        assert!(f.has(CONTAINERD_CONFIG));
        *f.drop_on.lock().unwrap() = None;
        f.log.lock().unwrap().clear();
        assert!(run().await.unwrap());
        assert!(f.ran("restart containerd"));
        // Once is enough, and an unchanged node is not written to.
        assert!(!run().await.unwrap());
        let log = f.log.lock().unwrap().join("\n");
        assert!(!log.contains("put ") && !log.contains("restart c"), "{log}");
    }

    fn release() -> &'static Release {
        release::release(None).unwrap()
    }

    /// What `kubeadm init` leaves on a node.
    fn initialised(f: &Fake) {
        for p in [ADMIN_CONF, KUBELET_CONF, ETCD_MANIFEST, ETCD_DATA] {
            f.touch(p);
        }
    }

    #[tokio::test]
    async fn an_interrupted_init_is_not_taken_as_a_cluster() {
        let f = Fake::with(&[]);
        let cp = f.node("cp-1", Role::ControlPlane);
        *f.drop_on.lock().unwrap() = Some("kubeadm init".into());
        let args = ["init"];
        assert!(
            enter(&cp, release(), INIT_CONFIG, "x", &args)
                .await
                .is_err()
        );
        assert!(!f.ran("kubeadm reset"), "it may be running");
        // Before the node could run anything: reset and tried again.
        let s = survey(&[&cp], &[&cp]).await.unwrap();
        assert!(s.primary.is_none());
        assert_eq!(s.leftovers, ["cp-1"]);
        // Later: only the user can tell.
        initialised(&f);
        let e = survey(&[&cp], &[&cp]).await.unwrap_err();
        assert!(matches!(e, KubeadmError::Interrupted { .. }), "{e}");
        assert!(!f.ran("kubeadm reset"));

        // Once kubeadm succeeded it is a cluster.
        *f.drop_on.lock().unwrap() = None;
        enter(&cp, release(), INIT_CONFIG, "x", &args)
            .await
            .unwrap();
        assert!(!f.has(STARTED_FILE) && !f.has(INIT_CONFIG));
        let s = survey(&[&cp], &[&cp]).await.unwrap();
        assert_eq!(s.primary.unwrap().node.name, "cp-1");
        assert!(s.leftovers.is_empty());
    }

    #[tokio::test]
    async fn an_interrupted_join_is_not_skipped() {
        let first = control_plane();
        let f = Fake::with(&[STARTED_FILE, KUBELET_CONF]);
        let cp = first.node("cp-1", Role::ControlPlane);
        let w = f.node("w-1", Role::Worker);
        let e = survey(&[&cp], &[&cp, &w]).await.unwrap_err();
        assert!(
            matches!(&e, KubeadmError::Interrupted { node } if node == "w-1"),
            "{e}"
        );
        // Not asked for: the others can still be built.
        assert!(survey(&[&cp], &[&cp]).await.is_ok());
        *f.pgrep.lock().unwrap() = Some("0");
        assert!(matches!(
            survey(&[&cp], &[&w]).await,
            Err(KubeadmError::StillRunning { .. })
        ));
    }

    #[tokio::test]
    async fn a_running_kubeadm_stops_a_removal() {
        let d = tempfile::tempdir().unwrap();
        let k = cluster(d.path());
        let first = control_planes(&etcd(1)).remove(0);
        let f = Fake::with(&[STARTED_FILE, KUBELET_CONF]);
        let nodes = [
            first.node("cp-1", Role::ControlPlane),
            f.node("w-2", Role::Worker),
        ];
        *f.pgrep.lock().unwrap() = Some("0");
        let e = k.remove_nodes(&nodes, &["w-2".into()]).await.unwrap_err();
        assert!(matches!(e, KubeadmError::StillRunning { .. }), "{e}");
        // No `pgrep` on the node: not the same as "not running".
        *f.pgrep.lock().unwrap() = Some("127");
        let e = k.remove_nodes(&nodes, &["w-2".into()]).await.unwrap_err();
        assert!(
            matches!(&e, KubeadmError::ProcessCheck { status, .. } if status == "127"),
            "{e}"
        );
        assert!(f.has(KUBELET_CONF));
        *f.pgrep.lock().unwrap() = None;
        k.remove_nodes(&nodes, &["w-2".into()]).await.unwrap();
        assert!(!f.has(KUBELET_CONF));
    }

    #[tokio::test]
    async fn a_control_plane_without_kubelet_conf_is_not_joined() {
        let first = control_plane();
        let f = Fake::with(&[ADMIN_CONF, ETCD_MANIFEST, ETCD_DATA, VERSION_FILE]);
        let a = first.node("cp-1", Role::ControlPlane);
        let b = f.node("cp-2", Role::ControlPlane);
        assert!(matches!(
            survey(&[&a, &b], &[&a, &b]).await,
            Err(KubeadmError::NoKubeletConf { node }) if node == "cp-2"
        ));
        // Not asked for: no obstacle, and not taken for a new node.
        let s = survey(&[&a, &b], &[&a]).await.unwrap();
        assert_eq!(s.primary.unwrap().node.name, "cp-1");
        assert!(s.fresh.is_empty());
    }

    #[tokio::test]
    async fn etcd_data_alone_is_left_alone() {
        let f = Fake::with(&[ETCD_DATA]);
        let cp = f.node("cp-1", Role::ControlPlane);
        assert!(matches!(
            survey(&[&cp], &[&cp]).await,
            Err(KubeadmError::EtcdData { .. })
        ));
        // Not kiti's marker, not `interrupted`.
        let f = Fake::with(&[ADMIN_CONF]);
        let cp = f.node("cp-1", Role::ControlPlane);
        assert!(matches!(
            survey(&[&cp], &[&cp]).await,
            Err(KubeadmError::AdminConfOnly { .. })
        ));
    }

    #[tokio::test]
    async fn an_interrupted_control_plane_is_no_primary() {
        let half = Fake::with(&[STARTED_FILE, ADMIN_CONF, KUBELET_CONF]);
        let whole = control_plane();
        let a = half.node("cp-1", Role::ControlPlane);
        let b = whole.node("cp-2", Role::ControlPlane);
        let w = Fake::with(&[]).node("w-1", Role::Worker);
        let s = survey(&[&a, &b], &[&w]).await.unwrap();
        assert_eq!(s.primary.unwrap().node.name, "cp-2");
        // Alone, it leaves open whether there is a cluster.
        assert!(matches!(
            survey(&[&a], &[&w]).await,
            Err(KubeadmError::Interrupted { .. })
        ));
    }

    #[tokio::test]
    async fn members_without_kitis_files_are_kept() {
        // Neither has kiti's version file: joined by hand.
        let first = control_plane();
        let by_hand = Fake::with(&[KUBELET_CONF]);
        // From a release that wrote no marker.
        let older = Fake::with(&[KUBELET_CONF, VERSION_FILE]);
        let cp = first.node("cp-1", Role::ControlPlane);
        let w1 = by_hand.node("w-1", Role::Worker);
        let w2 = older.node("w-2", Role::Worker);
        let s = survey(&[&cp], &[&cp, &w1, &w2]).await.unwrap();
        assert_eq!(s.primary.unwrap().node.name, "cp-1");
        assert!(s.leftovers.is_empty());
    }

    #[tokio::test]
    async fn no_second_cluster_next_to_one_without_admin_conf() {
        let f = Fake::with(&[KUBELET_CONF, ETCD_MANIFEST, ETCD_DATA]);
        let fresh = Fake::with(&[]);
        let a = fresh.node("cp-1", Role::ControlPlane);
        let b = f.node("cp-2", Role::ControlPlane);
        assert!(matches!(
            survey(&[&a, &b], &[&a]).await,
            Err(KubeadmError::NoAdminConf { node }) if node == "cp-2"
        ));
    }

    #[test]
    fn join_instructions_for_a_manual_worker() {
        let access = access();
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

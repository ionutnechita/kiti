// SPDX-License-Identifier: Apache-2.0
//! RKE2 clusters on the kit's nodes, installed over SSH.
//!
//! The Day-0 host downloads the pinned, digest-verified `rke2.linux-<arch>.tar.gz`,
//! mirrors the release's images into the Day-0 registry and pushes the tarball
//! to every node. Nodes extract it into `/usr/local`, get
//! `/etc/rancher/rke2/config.yaml` and `registries.yaml` (pulls go through the
//! Day-0 registry) and run `rke2-server` (control-plane/etcd) or `rke2-agent`
//! (workers). The first control-plane node creates the cluster; the others
//! join it on port 9345.

mod config;
mod error;
mod release;

use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use kiti_api::v1alpha1::{Cluster, Rke2Cluster};
use kiti_config::LoadedKit;
use kiti_core::Workspace;
use kiti_core::fs::{MODE_DIR_PRIVATE, ensure_dir};
use kiti_day0::RegistryAccess;
use kiti_kube::{DeleteOptions, KubeClient, ObjectRef, Propagation, WaitOptions};
use kiti_nodes::{ClusterNode, ClusterOutcome, ClusterReport, NodeAction, NodeReport, NodesError};
use secrecy::SecretString;

pub use config::{RESERVED_KEYS, is_server};
pub use error::Rke2Error;
pub use release::{RELEASES, Release, release};

use crate::config::{
    BIN, CONFIG, CONFIG_DIR, KILLALL, KUBECONFIG, PREFIX, REGISTRIES, REGISTRY_CA, STAGE_DIR,
    UNINSTALL,
};

/// How long a unit may take to become active (images are pulled on first start).
const START_TIMEOUT: Duration = Duration::from_mins(15);
const READY_TIMEOUT: Duration = Duration::from_mins(10);

/// The Rke2 cluster of one kit and workspace.
#[derive(Clone, Debug)]
pub struct Rke2 {
    pub ws: Workspace,
    pub name: String,
    pub spec: Rke2Cluster,
    /// `spec.host.ntp`, configured on every node before RKE2 starts.
    pub ntp: Vec<String>,
    /// The kit's proxy as a systemd drop-in for the RKE2 unit.
    pub proxy: Option<SecretString>,
}

/// What every node install needs.
struct Plan<'a> {
    release: &'static Release,
    access: &'a RegistryAccess,
    registries: Vec<u8>,
    token: SecretString,
}

impl Rke2 {
    pub fn for_kit(loaded: &LoadedKit) -> Result<Self, Rke2Error> {
        let Cluster::Rke2(spec) = &loaded.kit.spec.cluster else {
            return Err(Rke2Error::NotThisProvider(
                loaded.kit.spec.cluster.provider_name(),
            ));
        };
        Ok(Self {
            ws: Workspace::new(&loaded.base_dir),
            name: loaded.kit.metadata.name.clone(),
            spec: config::with_disabled(
                config::with_extensions(spec, &loaded.kit.spec.extensions),
                &loaded.kit.spec.services.rke2_disabled_charts(),
            ),
            ntp: loaded.kit.spec.host.ntp.clone(),
            proxy: node_proxy(loaded)?,
        })
    }

    fn token_file(&self) -> PathBuf {
        self.ws.state_dir().join("secrets").join("rke2-token")
    }

    /// The kit's token, or the one generated in the workspace (0600).
    fn token(&self) -> Result<SecretString, Rke2Error> {
        let file = self.token_file();
        if let Some(dir) = file.parent() {
            ensure_dir(dir, MODE_DIR_PRIVATE).map_err(|source| Rke2Error::Io {
                path: dir.to_owned(),
                source,
            })?;
        }
        let (token, _) = kiti_registry::load_or_generate_password(
            self.spec.token.as_ref(),
            self.ws.root(),
            &file,
        )
        .map_err(Rke2Error::Token)?;
        Ok(token)
    }

    fn kubeconfig(&self) -> PathBuf {
        kiti_nodes::kubeconfig::path(&self.ws)
    }

    /// What a node kiti does not install (another architecture, a machine
    /// prepared by hand) needs to join the cluster built from `nodes` (the
    /// kit's): the first server's address, the join token and the Day-0
    /// registry configuration; with `server`, the server settings too. The
    /// node must have this release of RKE2 installed.
    pub fn join_command(
        &self,
        access: &RegistryAccess,
        nodes: &[kiti_api::v1alpha1::Node],
        node_name: Option<&str>,
        server: bool,
    ) -> Result<kiti_nodes::JoinInstructions, Rke2Error> {
        let init = nodes
            .iter()
            .find(|n| is_server(n))
            .ok_or(Rke2Error::NoControlPlane)?;
        // The token is generated with the cluster: no kubeconfig, no cluster.
        if !self.kubeconfig().exists() {
            return Err(Rke2Error::NoCluster(init.name.clone()));
        }
        let mut j = config::join_instructions(
            &self.spec,
            &config::url(init.address, 9345),
            &self.token()?,
            access,
            node_name,
            server,
        );
        j.version = self.version_label();
        Ok(j)
    }

    fn version_label(&self) -> String {
        self.spec
            .version
            .clone()
            .unwrap_or_else(|| RELEASES[0].version.to_owned())
    }

    /// Download only: mirror the release's images into the Day-0 registry
    /// and cache its tarball for every architecture, so a later
    /// [`Rke2::build`] needs no internet.
    pub async fn fetch(
        &self,
        access: &RegistryAccess,
    ) -> Result<Vec<kiti_day0::MirroredImage>, Rke2Error> {
        let release = release::release(self.spec.version.as_deref())?;
        let client = kiti_day0::oci_client(access)?;
        let mirrored =
            kiti_day0::mirror_images(&client, access, &release.images(self.spec.cni)).await?;
        let download = access.downloader_options();
        for arch in [kiti_nodes::Arch::Amd64, kiti_nodes::Arch::Arm64] {
            match release.tarball(&self.ws, arch, &download).await {
                Ok(_) | Err(Rke2Error::NoArtifact { .. }) => {}
                Err(e) => return Err(e),
            }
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
    ) -> Result<ClusterReport, Rke2Error> {
        let release = release::release(self.spec.version.as_deref())?;
        let init = init_node(nodes)?;
        let init_addr = init.node.address;
        check_known(nodes, only)?;
        let selected: Vec<&ClusterNode> = nodes
            .iter()
            .filter(|n| only.is_empty() || only.contains(&n.node.name))
            .collect();
        // Refuse version changes before touching anything.
        for n in &selected {
            check_version(n, release).await?;
        }

        let images = release.images(self.spec.cni);
        tracing::info!(
            count = images.len(),
            version = release.version,
            "mirroring RKE2 images"
        );
        let client = kiti_day0::oci_client(access)?;
        kiti_day0::mirror_images(&client, access, &images).await?;

        let plan = Plan {
            release,
            access,
            registries: config::registries(access),
            token: self.token()?,
        };
        let is_selected = |n: &ClusterNode| selected.iter().any(|s| s.node.name == n.node.name);
        let mut actions: Vec<(String, NodeAction)> = Vec::new();

        if is_selected(init) {
            actions.push((
                init.node.name.clone(),
                self.install(&plan, init, None).await?,
            ));
        } else if !init.remote.is_active("rke2-server").await? {
            return Err(Rke2Error::NoCluster(init.node.name.clone()));
        }
        self.fetch_kubeconfig(init).await?;

        // Other servers one at a time (etcd membership changes serially).
        for n in nodes.iter().filter(|n| {
            config::is_server(&n.node) && n.node.name != init.node.name && is_selected(n)
        }) {
            actions.push((
                n.node.name.clone(),
                self.install(&plan, n, Some(init_addr)).await?,
            ));
        }
        let agents: Vec<_> = nodes
            .iter()
            .filter(|n| !config::is_server(&n.node) && is_selected(n))
            .collect();
        let joined = futures::future::try_join_all(
            agents
                .iter()
                .map(|n| self.install(&plan, n, Some(init_addr))),
        )
        .await?;
        actions.extend(agents.iter().map(|n| n.node.name.clone()).zip(joined));

        let kube = KubeClient::from_kubeconfig_file(&self.kubeconfig(), None).await?;
        let refs: Vec<_> = selected
            .iter()
            .map(|n| ObjectRef::new("v1", "Node", None, &n.node.name))
            .collect();
        tracing::info!(nodes = refs.len(), "waiting for nodes to be Ready");
        kube.wait_ready(&refs, &WaitOptions::with_timeout(READY_TIMEOUT))
            .await?;

        let action_of = |name: &str| {
            actions
                .iter()
                .find(|(n, _)| n == name)
                .map_or(NodeAction::Skipped, |(_, a)| *a)
        };
        let reports = node_reports(nodes, action_of);
        let outcome = if action_of(&init.node.name) == NodeAction::Initialized {
            ClusterOutcome::Created
        } else if reports
            .iter()
            .all(|r| matches!(r.action, NodeAction::Unchanged | NodeAction::Skipped))
        {
            ClusterOutcome::Unchanged
        } else {
            ClusterOutcome::Changed
        };
        Ok(ClusterReport {
            cluster: self.name.clone(),
            provider: "rke2".into(),
            outcome,
            version: release.version.to_owned(),
            kubeconfig: Some(self.kubeconfig()),
            nodes: reports,
        })
    }

    /// Install RKE2 on one node and start (or restart) its unit when
    /// something changed. `join` is the first server's address for every
    /// node but that server.
    async fn install(
        &self,
        plan: &Plan<'_>,
        n: &ClusterNode,
        join: Option<IpAddr>,
    ) -> Result<NodeAction, Rke2Error> {
        let r = &n.remote;
        let name = n.node.name.as_str();
        // Clocks first: certificates and etcd depend on them.
        kiti_nodes::system::configure_ntp(r, &self.ntp).await?;
        let arch = r.arch().await?;
        let (tarball, digest) = plan
            .release
            .tarball(&self.ws, arch, &plan.access.downloader_options())
            .await?;
        let staged = format!("{STAGE_DIR}/{}", Release::tarball_name(arch));
        let uploaded = r.upload(&tarball, &digest, &staged, 0o600).await?;
        if uploaded || !r.exists(BIN).await? {
            tracing::info!(
                node = name,
                version = plan.release.version,
                "installing RKE2"
            );
            r.run(["tar", "-xzf", &staged, "-C", PREFIX, "--no-same-owner"])
                .await?;
            r.systemctl(&["daemon-reload"]).await?;
        }

        let mut changed = false;
        if let Some(ca) = &plan.access.ca_pem {
            changed |= r.write(REGISTRY_CA, ca, 0o644).await?;
        }
        changed |= r.write(REGISTRIES, &plan.registries, 0o600).await?;
        let had_config = r.exists(CONFIG).await?;
        let cfg = config::node_config(&self.spec, &n.node, join, &plan.token);
        changed |= r.write(CONFIG, &cfg, 0o600).await?;

        let unit = config::unit(&n.node);
        changed |= kiti_nodes::system::configure_proxy(r, self.proxy.as_ref(), &[unit]).await?;
        r.systemctl(&["enable", "--quiet", unit]).await?;
        let active = r.is_active(unit).await?;
        let action = if !had_config {
            if join.is_none() {
                NodeAction::Initialized
            } else {
                NodeAction::Joined
            }
        } else if changed || !active {
            NodeAction::Reconfigured
        } else {
            return Ok(NodeAction::Unchanged);
        };
        let verb = if active { "restart" } else { "start" };
        tracing::info!(node = name, unit, verb, "starting RKE2");
        r.systemctl(&[verb, "--no-block", unit]).await?;
        wait_active(n, unit).await?;
        Ok(action)
    }

    /// Copy the init node's admin kubeconfig into the workspace, pointed at
    /// the node's address.
    async fn fetch_kubeconfig(&self, init: &ClusterNode) -> Result<(), Rke2Error> {
        let raw = init
            .remote
            .read(KUBECONFIG)
            .await?
            .ok_or_else(|| Rke2Error::NoKubeconfig(init.node.name.clone()))?;
        let server = config::url(init.node.address, 6443);
        let kc = kiti_nodes::kubeconfig::rewrite(&raw, &server, &self.name)?;
        kiti_nodes::kubeconfig::store(&self.kubeconfig(), &kc)?;
        Ok(())
    }

    /// Drain and delete `names` from the cluster, then uninstall them.
    pub async fn remove_nodes(
        &self,
        nodes: &[ClusterNode],
        names: &[String],
    ) -> Result<ClusterReport, Rke2Error> {
        let init = init_node(nodes)?;
        check_known(nodes, names)?;
        if names.contains(&init.node.name) {
            return Err(Rke2Error::InitNode(init.node.name.clone()));
        }
        let servers = nodes.iter().filter(|n| config::is_server(&n.node)).count();
        let removing = nodes
            .iter()
            .filter(|n| config::is_server(&n.node) && names.contains(&n.node.name))
            .count();
        check_quorum(servers, removing)?;

        // The init node stays, so its kubeconfig is current.
        self.fetch_kubeconfig(init).await?;
        let kube = KubeClient::from_kubeconfig_file(&self.kubeconfig(), None).await?;
        let mut done = Vec::new();
        for n in removal_order(nodes, init)
            .into_iter()
            .filter(|n| names.contains(&n.node.name))
        {
            let name = n.node.name.as_str();
            if let Err(e) = cordon(&kube, name).await {
                tracing::warn!(node = name, error = %e, "cordon failed");
            }
            let opts = DeleteOptions {
                propagation: Propagation::Background,
                wait: WaitOptions::with_timeout(Duration::from_mins(2)),
                dry_run: false,
            };
            kube.delete(vec![ObjectRef::new("v1", "Node", None, name)], &opts)
                .await?;
            let did = uninstall(n).await?;
            done.push((name.to_owned(), did));
        }
        let reports = node_reports(nodes, |name| match done.iter().find(|(n, _)| n == name) {
            Some((_, true)) => NodeAction::Removed,
            _ => NodeAction::Skipped,
        });
        Ok(ClusterReport {
            cluster: self.name.clone(),
            provider: "rke2".into(),
            outcome: if done.iter().any(|(_, d)| *d) {
                ClusterOutcome::Changed
            } else {
                ClusterOutcome::Unchanged
            },
            version: self.version_label(),
            kubeconfig: Some(self.kubeconfig()),
            nodes: reports,
        })
    }

    /// Uninstall the cluster from every node.
    pub async fn remove(&self, nodes: &[ClusterNode]) -> Result<ClusterReport, Rke2Error> {
        let mut done = Vec::new();
        let order = match init_node(nodes) {
            Ok(init) => removal_order(nodes, init),
            Err(_) => nodes.iter().collect(),
        };
        for n in order {
            done.push((n.node.name.clone(), uninstall(n).await?));
        }
        let mut local = false;
        let mut files = vec![self.kubeconfig(), self.ws.run_dir().join("rke2")];
        if self.spec.token.is_none() {
            files.push(self.token_file());
        }
        for f in files {
            let res = if f.is_dir() {
                std::fs::remove_dir_all(&f)
            } else {
                std::fs::remove_file(&f)
            };
            match res {
                Ok(()) => local = true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(source) => return Err(Rke2Error::Io { path: f, source }),
            }
        }
        let reports = node_reports(nodes, |name| match done.iter().find(|(n, _)| n == name) {
            Some((_, true)) => NodeAction::Removed,
            _ => NodeAction::Skipped,
        });
        Ok(ClusterReport {
            cluster: self.name.clone(),
            provider: "rke2".into(),
            outcome: if local || done.iter().any(|(_, d)| *d) {
                ClusterOutcome::Removed
            } else {
                ClusterOutcome::Unchanged
            },
            version: self.version_label(),
            kubeconfig: None,
            nodes: reports,
        })
    }
}

/// The first node with role `control-plane`.
/// `spec.host.proxy` rendered for the nodes (no-proxy list with the Day-0
/// host and registry once `kiti init` ran).
fn node_proxy(loaded: &LoadedKit) -> Result<Option<SecretString>, Rke2Error> {
    let ws = Workspace::new(&loaded.base_dir);
    let state = kiti_day0::Day0State::load(&ws.run_dir())?;
    let proxy = kiti_day0::resolve_proxy(
        loaded,
        state.as_ref().map(|s| s.host_address),
        state.as_ref().map(|s| s.registry.as_str()),
    )?;
    Ok(proxy.map(|p| kiti_day0::node_proxy_files(&p).systemd_dropin))
}

fn init_node(nodes: &[ClusterNode]) -> Result<&ClusterNode, Rke2Error> {
    nodes
        .iter()
        .find(|n| n.node.has_role(kiti_api::v1alpha1::Role::ControlPlane))
        .ok_or(Rke2Error::NoControlPlane)
}

fn check_known(nodes: &[ClusterNode], names: &[String]) -> Result<(), Rke2Error> {
    match names
        .iter()
        .find(|name| !nodes.iter().any(|n| &n.node.name == *name))
    {
        Some(unknown) => Err(Rke2Error::UnknownNode(unknown.clone())),
        None => Ok(()),
    }
}

/// Removing one server at a time keeps etcd quorum while the others are
/// healthy; removing several must leave a majority of the current members.
fn check_quorum(servers: usize, removing: usize) -> Result<(), Rke2Error> {
    if removing > 1 && servers - removing < servers / 2 + 1 {
        return Err(Rke2Error::Quorum { servers, removing });
    }
    Ok(())
}

/// Agents first, then the other servers, the init node last.
fn removal_order<'a>(nodes: &'a [ClusterNode], init: &ClusterNode) -> Vec<&'a ClusterNode> {
    let mut order: Vec<_> = nodes
        .iter()
        .filter(|n| !config::is_server(&n.node))
        .collect();
    order.extend(
        nodes
            .iter()
            .filter(|n| config::is_server(&n.node) && n.node.name != init.node.name),
    );
    order.extend(nodes.iter().filter(|n| n.node.name == init.node.name));
    order
}

fn node_reports(nodes: &[ClusterNode], action: impl Fn(&str) -> NodeAction) -> Vec<NodeReport> {
    nodes
        .iter()
        .map(|n| NodeReport {
            name: n.node.name.clone(),
            roles: n.node.roles.iter().copied().collect(),
            action: action(&n.node.name),
        })
        .collect()
}

/// An installed RKE2 must be the kit's version.
async fn check_version(n: &ClusterNode, release: &Release) -> Result<(), Rke2Error> {
    if !n.remote.exists(BIN).await? {
        return Ok(());
    }
    let out = n.remote.run([BIN, "--version"]).await?.stdout_str();
    match release::parse_version(&out) {
        Some(v) if v != release.version => Err(Rke2Error::VersionMismatch {
            node: n.node.name.clone(),
            installed: v.to_owned(),
            wanted: release.version,
        }),
        _ => Ok(()),
    }
}

async fn wait_active(n: &ClusterNode, unit: &'static str) -> Result<(), Rke2Error> {
    let what = format!("{unit} active");
    match n
        .remote
        .wait_for(
            &what,
            ["systemctl", "is-active", "--quiet", unit],
            START_TIMEOUT,
        )
        .await
    {
        Ok(()) => Ok(()),
        Err(NodesError::Timeout { seconds, .. }) => {
            let log = n
                .remote
                .run([
                    "journalctl",
                    "-u",
                    unit,
                    "-n",
                    "20",
                    "--no-pager",
                    "-o",
                    "cat",
                ])
                .await
                .map(|o| o.stdout_str())
                .unwrap_or_default();
            Err(Rke2Error::NotStarted {
                node: n.node.name.clone(),
                unit,
                seconds,
                log,
            })
        }
        Err(e) => Err(e.into()),
    }
}

async fn cordon(kube: &KubeClient, name: &str) -> Result<(), kiti_kube::KubeError> {
    let obj: kiti_kube::DynamicObject = serde_json::from_value(serde_json::json!({
        "apiVersion": "v1",
        "kind": "Node",
        "metadata": { "name": name },
        "spec": { "unschedulable": true },
    }))
    .expect("static object");
    kube.apply(vec![obj], &kiti_kube::ApplyOptions::default())
        .await?;
    Ok(())
}

/// Stop everything RKE2 runs, uninstall it and remove kiti's files.
/// Returns whether anything was there.
async fn uninstall(n: &ClusterNode) -> Result<bool, Rke2Error> {
    let r = &n.remote;
    let installed = r.exists(UNINSTALL).await?;
    if installed {
        tracing::info!(node = n.node.name.as_str(), "uninstalling RKE2");
        if r.exists(KILLALL).await? {
            r.run([KILLALL]).await?;
        }
        r.run([UNINSTALL]).await?;
    }
    let leftovers = r.exists(STAGE_DIR).await? || r.exists(CONFIG_DIR).await?;
    if leftovers {
        r.remove(&[STAGE_DIR, CONFIG_DIR]).await?;
    }
    Ok(installed || leftovers)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    use kiti_api::v1alpha1::{Node, Role};
    use kiti_nodes::Remote;

    use super::*;

    fn node(name: &str, roles: &[Role]) -> ClusterNode {
        ClusterNode {
            node: Node {
                name: name.into(),
                address: "10.0.0.1".parse().unwrap(),
                mac: None,
                roles: roles.iter().copied().collect::<BTreeSet<_>>(),
                ssh: None,
                bmc: None,
                labels: BTreeMap::new(),
            },
            remote: Remote::new(name, Arc::new(kiti_exec::Local::default())),
        }
    }

    #[test]
    fn init_node_and_removal_order() {
        let srv = [Role::ControlPlane, Role::Etcd];
        let nodes = [
            node("w-1", &[Role::Worker]),
            node("cp-1", &srv),
            node("cp-2", &srv),
            node("w-2", &[Role::Worker]),
        ];
        let init = init_node(&nodes).unwrap();
        assert_eq!(init.node.name, "cp-1");
        let order: Vec<_> = removal_order(&nodes, init)
            .iter()
            .map(|n| n.node.name.as_str())
            .collect();
        assert_eq!(order, ["w-1", "w-2", "cp-2", "cp-1"]);
        assert!(matches!(
            init_node(&nodes[..1]),
            Err(Rke2Error::NoControlPlane)
        ));
        assert!(check_known(&nodes, &["w-2".into()]).is_ok());
        assert!(matches!(
            check_known(&nodes, &["nope".into()]),
            Err(Rke2Error::UnknownNode(_))
        ));
    }

    #[test]
    fn quorum() {
        assert!(check_quorum(3, 1).is_ok());
        assert!(check_quorum(2, 1).is_ok());
        assert!(check_quorum(5, 2).is_ok());
        assert!(check_quorum(3, 2).is_err());
        assert!(check_quorum(5, 3).is_err());
    }
}

#[cfg(test)]
mod send_check {
    fn assert_send<T: Send>(_: T) {}

    #[expect(dead_code, reason = "only needs to type-check")]
    fn futures_are_send(
        p: &super::Rke2,
        a: &kiti_day0::RegistryAccess,
        n: &[kiti_nodes::ClusterNode],
    ) {
        assert_send(p.build(a, n, &[]));
        assert_send(p.remove_nodes(n, &[]));
        assert_send(p.remove(n));
    }
}

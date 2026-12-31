// SPDX-License-Identifier: Apache-2.0
//! Cluster lifecycle (`build`, `join`, `remove`), dispatched to the kit's
//! provider. Every provider kiti builds with makes nodes pull through the
//! Day-0 registry and stores the admin kubeconfig at [`kubeconfig_path`].
//! An `existing` cluster is only checked and recorded (see
//! [`kiti_service::ClusterAccess`]).

pub mod kubeconfig;
mod plugin;

use std::path::{Path, PathBuf};

use kiti_api::v1alpha1::{Cluster, Node, Role};
use kiti_capi::Capi;
use kiti_config::{Finding, LoadedKit, Severity};
use kiti_core::Workspace;
use kiti_kind::{BuildOutcome, Kind};
use kiti_kubeadm::Kubeadm;
use kiti_nodes::{
    ClusterNode, ClusterOutcome, ClusterReport, RestoreReport, SnapshotFile, SnapshotReport,
    UnknownHosts, connect_nodes, try_connect_nodes,
};
use kiti_rke2::Rke2;
use kiti_service::{ClusterAccess, ExistingRecord};
use secrecy::ExposeSecret as _;

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum ClusterError {
    #[error("provider `{provider}` cannot {what}")]
    #[diagnostic(code(kiti::cluster::unsupported))]
    Unsupported {
        provider: &'static str,
        what: &'static str,
    },

    #[error("node `{0}` is not in the kit's `spec.nodes`")]
    #[diagnostic(
        code(kiti::cluster::unknown_node),
        help("a node is removed while it is still listed; delete it from the kit afterwards")
    )]
    UnknownNode(String),

    #[error("restoring replaces the whole state of the cluster `{0}`")]
    #[diagnostic(
        code(kiti::cluster::restore_force),
        help(
            "objects created after the snapshot are lost, deleted ones come back, and the API is down meanwhile. Take a snapshot of the current state if you can, then pass `--force`"
        )
    )]
    RestoreForce(String),

    #[error("the cluster runs {actual}, the kit expects {expected}")]
    #[diagnostic(
        code(kiti::cluster::existing_version),
        help("fix `spec.cluster.version`, or drop it")
    )]
    ExistingVersion { expected: String, actual: String },

    #[error("the cluster plugin has no `{0}`")]
    #[diagnostic(
        code(kiti::cluster::plugin_method),
        help(
            "a cluster plugin provides `<namespace>.build` and `<namespace>.remove`; check `spec.cluster.namespace`"
        )
    )]
    PluginMethod(String),

    #[error("cluster plugin `{name}` failed")]
    #[diagnostic(code(kiti::cluster::plugin))]
    Plugin {
        name: String,
        #[source]
        source: kiti_plugin::PluginError,
    },

    #[error("cluster plugin `{name}` answered something else than {expected}")]
    #[diagnostic(code(kiti::cluster::plugin_answer))]
    PluginAnswer {
        name: String,
        expected: &'static str,
    },

    #[error(transparent)]
    #[diagnostic(transparent)]
    PluginExecutable(#[from] kiti_plugin::external::ExternalError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Nodes(#[from] kiti_nodes::NodesError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Snapshot(#[from] kiti_nodes::SnapshotError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Service(#[from] kiti_service::ServiceError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Kube(#[from] kiti_kube::KubeError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Kubeconfig(#[from] kubeconfig::KubeconfigError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Capi(#[from] kiti_capi::CapiError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Day0(#[from] kiti_day0::Day0Error),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Inventory(#[from] kiti_nodes::InventoryError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Kind(#[from] kiti_kind::KindError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Rke2(#[from] kiti_rke2::Rke2Error),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Kubeadm(#[from] kiti_kubeadm::KubeadmError),
}

/// How nodes are reached.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    pub unknown_hosts: UnknownHosts,
}

/// The admin kubeconfig of the kit's cluster (`.kiti/run/kubeconfig`);
/// unused by `existing` clusters.
pub fn kubeconfig_path(loaded: &LoadedKit) -> PathBuf {
    kiti_nodes::kubeconfig::path(&Workspace::new(&loaded.base_dir))
}

/// The cluster's kubeconfig reduced to its context, renamed
/// `kiti-<kit>` (see [`kubeconfig::export`] and [`kubeconfig::merge_into`]).
pub fn kubeconfig_for_export(loaded: &LoadedKit) -> Result<serde_norway::Value, ClusterError> {
    let access = ClusterAccess::for_kit(loaded);
    if !access.is_available() {
        return Err(kiti_service::ServiceError::NoCluster(access.describe()).into());
    }
    let yaml = access.kubeconfig()?;
    Ok(kubeconfig::single(
        yaml.expose_secret(),
        access.context(),
        &kubeconfig::entry_name(&loaded.kit.metadata.name),
    )?)
}

/// `cluster build` of an existing cluster: it must answer (and run the
/// kit's `version`, when set); the record is written or refreshed.
async fn build_existing(
    loaded: &LoadedKit,
    expected: Option<&str>,
) -> Result<ClusterReport, ClusterError> {
    let access = ClusterAccess::for_kit(loaded);
    let client = access.connect().await?;
    let version = client.server_version().await?.git_version;
    if let Some(want) = expected {
        let base = |v: &str| v.split('+').next().unwrap_or_default().to_owned();
        if base(want) != base(&version) {
            return Err(ClusterError::ExistingVersion {
                expected: want.to_owned(),
                actual: version,
            });
        }
    }
    let yaml = access.kubeconfig()?;
    let one = kubeconfig::single(yaml.expose_secret(), access.context(), "x")?;
    let record = ExistingRecord {
        server: one["clusters"][0]["cluster"]["server"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        context: access.context().map_or_else(
            || {
                serde_norway::from_str::<serde_norway::Value>(yaml.expose_secret())
                    .ok()
                    .and_then(|d| d["current-context"].as_str().map(str::to_owned))
                    .unwrap_or_default()
            },
            str::to_owned,
        ),
        version: version.clone(),
    };
    let before = access.record()?;
    access.save_record(&record)?;
    Ok(ClusterReport {
        cluster: record.server.clone(),
        provider: "existing".into(),
        outcome: if before.as_ref() == Some(&record) {
            ClusterOutcome::Unchanged
        } else {
            ClusterOutcome::Created
        },
        version,
        kubeconfig: None,
        nodes: Vec::new(),
    })
}

enum Provider {
    Kind(Kind),
    Rke2(Rke2),
    Kubeadm(Kubeadm),
    Capi(Box<Capi>),
    Existing(Option<String>),
    Plugin(kiti_api::v1alpha1::PluginCluster),
}

fn provider(loaded: &LoadedKit) -> Result<Provider, ClusterError> {
    Ok(match &loaded.kit.spec.cluster {
        Cluster::Kind(_) => Provider::Kind(Kind::for_kit(loaded)?),
        Cluster::Rke2(_) => Provider::Rke2(Rke2::for_kit(loaded)?),
        Cluster::Kubeadm(_) => Provider::Kubeadm(Kubeadm::for_kit(loaded)?),
        Cluster::Capi(_) => Provider::Capi(Box::new(Capi::for_kit(loaded)?)),
        Cluster::Existing(e) => Provider::Existing(e.version.clone()),
        Cluster::Plugin(p) => Provider::Plugin(p.clone()),
    })
}

/// The Kubernetes version the kit's cluster runs, when the kit tells: the
/// release kiti pins for the provider or, for a cluster kiti does not
/// build, `spec.cluster.version`.
pub fn kubernetes_version(cluster: &Cluster) -> Result<Option<String>, ClusterError> {
    let version = cluster.version();
    Ok(match cluster {
        Cluster::Kind(_) => Some(kiti_kind::kubernetes_version(version)?.to_owned()),
        Cluster::Rke2(_) => Some(kiti_rke2::release(version)?.version.to_owned()),
        Cluster::Kubeadm(_) => Some(kiti_kubeadm::kubernetes_version(version)?.to_owned()),
        Cluster::Capi(_) => Some(kiti_capi::release(version)?.version.to_owned()),
        Cluster::Existing(_) | Cluster::Plugin(_) => version.map(str::to_owned),
    })
}

/// `kiti kit validate`: a finding for a `spec.cluster.version` the provider
/// has no pinned release for.
pub fn check_version(cluster: &Cluster) -> Option<Finding> {
    let e = kubernetes_version(cluster).err()?;
    let message = match miette::Diagnostic::help(&e) {
        Some(help) => format!("{e}; {help}"),
        None => e.to_string(),
    };
    Some(Finding {
        severity: Severity::Error,
        code: "cluster.version-unsupported",
        path: "spec.cluster.version".into(),
        message,
    })
}

async fn nodes(loaded: &LoadedKit, opts: Options) -> Result<Vec<ClusterNode>, ClusterError> {
    Ok(connect_nodes(loaded, opts.unknown_hosts).await?)
}

fn check_names(loaded: &LoadedKit, names: &[String]) -> Result<(), ClusterError> {
    for n in names {
        if !loaded.kit.spec.nodes.iter().any(|k| &k.name == n) {
            return Err(ClusterError::UnknownNode(n.clone()));
        }
    }
    Ok(())
}

/// Create the cluster, or bring it to the kit (join missing nodes).
pub async fn build(loaded: &LoadedKit, opts: Options) -> Result<ClusterReport, ClusterError> {
    let provider = provider(loaded)?;
    match &provider {
        Provider::Existing(v) => return build_existing(loaded, v.as_deref()).await,
        Provider::Plugin(p) => return plugin::build(loaded, p, &[]).await,
        _ => {}
    }
    let access = kiti_day0::registry_access(loaded)?;
    before_build(loaded, &access);
    let report = match provider {
        Provider::Kind(k) => {
            let r = k.build(&access).await?;
            ClusterReport {
                cluster: r.cluster,
                provider: "kind".into(),
                outcome: match r.outcome {
                    BuildOutcome::Created => ClusterOutcome::Created,
                    BuildOutcome::Unchanged => ClusterOutcome::Unchanged,
                },
                version: r.node_image,
                kubeconfig: Some(r.kubeconfig),
                nodes: Vec::new(),
            }
        }
        Provider::Rke2(p) => p.build(&access, &nodes(loaded, opts).await?, &[]).await?,
        Provider::Kubeadm(p) => p.build(&access, &nodes(loaded, opts).await?, &[]).await?,
        Provider::Capi(p) => Box::pin(p.build(&access, &[])).await?,
        Provider::Existing(_) | Provider::Plugin(_) => unreachable!("handled above"),
    };
    if nodes_configured(&loaded.kit.spec.cluster, report.outcome) {
        record_registries(&access);
    }
    Ok(report)
}

/// Whether a build that ended with `outcome` configured every node. Cluster
/// API machines are configured when they are installed; a later build only
/// updates the templates, so what running machines know stays as it was.
fn nodes_configured(cluster: &Cluster, outcome: ClusterOutcome) -> bool {
    !matches!(cluster, Cluster::Capi(_)) || outcome == ClusterOutcome::Created
}

/// A build that fails half-way leaves nodes in an unknown state. Not so with
/// Cluster API: machines keep the registries they are installed with, so what
/// the first build gives them is recorded before it can be interrupted.
fn before_build(loaded: &LoadedKit, access: &kiti_day0::RegistryAccess) {
    if !matches!(loaded.kit.spec.cluster, Cluster::Capi(_)) {
        forget_registries(loaded);
    } else if !kubeconfig_path(loaded).exists() && !access.has_node_registries() {
        record_registries(access);
    }
}

/// Remember that the nodes know the registries of `access`. Without the
/// record they are only told again, so a failure is no reason to fail.
fn record_registries(access: &kiti_day0::RegistryAccess) {
    if let Err(e) = access.record_node_registries() {
        tracing::warn!(error = %e, "could not record the registries the nodes know; the next step that mirrors images updates them again");
    }
}

fn forget_registries(loaded: &LoadedKit) {
    if let Err(e) = kiti_day0::forget_node_registries(&Workspace::new(&loaded.base_dir)) {
        tracing::warn!(error = %e, "could not forget the registries the nodes know; if this command fails, nodes may miss new registry mirrors until `kiti cluster build`");
    }
}

/// What [`sync_registry_mirrors`] did about registries first mirrored
/// after the cluster was built.
#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorSync {
    /// Registries the nodes were not configured for.
    pub registries: Vec<String>,
    /// Nodes whose mirror configuration was updated (`kind` for all nodes
    /// of a KIND cluster).
    pub nodes: Vec<String>,
    /// Why the nodes were not updated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending: Option<String>,
}

/// Point a built cluster's nodes at the registries mirrored since they were
/// last configured ([`kiti_day0::RegistryAccess::registries_new_to_nodes`]):
/// KIND and kubeadm nodes are updated in place (containerd reads `certs.d`
/// on every pull). RKE2 renders its containerd configuration at start, so it
/// keeps a warning to run `kiti cluster build` again; CAPI machines are
/// templated, so theirs says that running ones are not updated. `None` when
/// no registry was added or there is no cluster yet.
pub async fn sync_registry_mirrors(
    loaded: &LoadedKit,
    opts: Options,
) -> Result<Option<MirrorSync>, ClusterError> {
    let Some(access) = kiti_day0::existing_registry_access(loaded)? else {
        return Ok(None);
    };
    let registries: Vec<String> = access.registries_new_to_nodes().into_iter().collect();
    if registries.is_empty() {
        return Ok(None);
    }
    let mut sync = MirrorSync {
        registries,
        ..MirrorSync::default()
    };
    match provider(loaded)? {
        Provider::Kind(k) => {
            if !k.refresh_registry_hosts(&access)? {
                return Ok(None);
            }
            sync.nodes.push("kind".into());
        }
        Provider::Kubeadm(p) => {
            if !kubeconfig_path(loaded).exists() {
                return Ok(None);
            }
            sync.nodes = p
                .refresh_registry_hosts(&access, &nodes(loaded, opts).await?)
                .await?;
        }
        p @ (Provider::Rke2(_) | Provider::Capi(_)) => {
            if !kubeconfig_path(loaded).exists() {
                return Ok(None);
            }
            let why = if matches!(p, Provider::Capi(_)) {
                "Cluster API machines get registry mirrors when they are installed; kiti does not update running ones, which may pull from these registries directly (`kiti cluster build` updates the templates only)"
            } else {
                "RKE2 nodes take new registry mirrors only from `kiti cluster build`: run it again so they pull from these registries through the Day-0 registry"
            };
            tracing::warn!(registries = ?sync.registries, "{why}");
            sync.pending = Some(why.into());
        }
        Provider::Existing(_) | Provider::Plugin(_) => return Ok(None),
    }
    if sync.pending.is_none() {
        record_registries(&access);
        tracing::info!(registries = ?sync.registries, nodes = ?sync.nodes, "registry mirrors updated on the nodes");
    }
    Ok(Some(sync))
}

/// Install and join only `names` (nodes of the kit).
pub async fn join(
    loaded: &LoadedKit,
    names: &[String],
    opts: Options,
) -> Result<ClusterReport, ClusterError> {
    check_names(loaded, names)?;
    let provider = provider(loaded)?;
    if let Provider::Plugin(p) = &provider {
        return plugin::build(loaded, p, names).await;
    }
    let access = kiti_day0::registry_access(loaded)?;
    match provider {
        Provider::Kind(_) => Err(ClusterError::Unsupported {
            provider: "kind",
            what: "join nodes (change `workers` and build again)",
        }),
        Provider::Rke2(p) => Ok(p.build(&access, &nodes(loaded, opts).await?, names).await?),
        Provider::Kubeadm(p) => Ok(p.build(&access, &nodes(loaded, opts).await?, names).await?),
        Provider::Capi(p) => Ok(Box::pin(p.build(&access, names)).await?),
        Provider::Existing(_) => Err(ClusterError::Unsupported {
            provider: "existing",
            what: "join nodes (it is managed elsewhere)",
        }),
        Provider::Plugin(_) => unreachable!("handled above"),
    }
}

/// Remove `names` from the cluster, or the whole cluster when empty.
pub async fn remove(
    loaded: &LoadedKit,
    names: &[String],
    opts: Options,
) -> Result<ClusterReport, ClusterError> {
    check_names(loaded, names)?;
    let provider = provider(loaded)?;
    if names.is_empty() {
        forget_registries(loaded);
    }
    match provider {
        Provider::Kind(k) => {
            if !names.is_empty() {
                return Err(ClusterError::Unsupported {
                    provider: "kind",
                    what: "remove single nodes",
                });
            }
            // Not fatal: a cached `kind` needs no download.
            let download = kiti_day0::download_options(&loaded.kit, &loaded.base_dir)
                .inspect_err(|e| tracing::warn!(error = %e, "the kit's proxy is not used"))
                .unwrap_or_default();
            let existed = k.remove(&download).await?;
            Ok(ClusterReport {
                cluster: k.name().to_owned(),
                provider: "kind".into(),
                outcome: if existed {
                    ClusterOutcome::Removed
                } else {
                    ClusterOutcome::Unchanged
                },
                version: String::new(),
                kubeconfig: None,
                nodes: Vec::new(),
            })
        }
        Provider::Rke2(p) => {
            let all = nodes(loaded, opts).await?;
            Ok(if names.is_empty() {
                p.remove(&all).await?
            } else {
                p.remove_nodes(&all, names).await?
            })
        }
        Provider::Kubeadm(p) => {
            let all = nodes(loaded, opts).await?;
            Ok(if names.is_empty() {
                p.remove(&all).await?
            } else {
                p.remove_nodes(&all, names).await?
            })
        }
        Provider::Capi(p) => Ok(if names.is_empty() {
            p.remove().await?
        } else {
            p.remove_nodes(names).await?
        }),
        Provider::Plugin(p) => plugin::remove(loaded, &p, names).await,
        Provider::Existing(_) => {
            if !names.is_empty() {
                return Err(ClusterError::Unsupported {
                    provider: "existing",
                    what: "remove nodes (it is managed elsewhere)",
                });
            }
            // Only forgotten: the cluster itself is never touched.
            let access = ClusterAccess::for_kit(loaded);
            let server = access.record()?.map(|r| r.server).unwrap_or_default();
            Ok(ClusterReport {
                cluster: server,
                provider: "existing".into(),
                outcome: if access.forget()? {
                    ClusterOutcome::Removed
                } else {
                    ClusterOutcome::Unchanged
                },
                version: String::new(),
                kubeconfig: None,
                nodes: Vec::new(),
            })
        }
    }
}

/// Save a snapshot of the cluster's etcd to `to` (a new file, or an existing
/// directory; default: `.kiti/snapshots`). One healthy control plane is
/// enough. The file holds every Secret of the cluster.
pub async fn snapshot(
    loaded: &LoadedKit,
    to: Option<&Path>,
    opts: Options,
) -> Result<SnapshotReport, ClusterError> {
    match provider(loaded)? {
        Provider::Rke2(p) => {
            let servers = reachable(loaded, opts, kiti_rke2::is_server).await?;
            Ok(p.snapshot(&servers, to).await?)
        }
        Provider::Kubeadm(p) => {
            let cps = reachable(loaded, opts, |n| n.has_role(Role::ControlPlane)).await?;
            Ok(p.snapshot(&cps, to).await?)
        }
        _ => Err(ClusterError::Unsupported {
            provider: loaded.kit.spec.cluster.provider_name(),
            what: "take etcd snapshots (only `kubeadm` and `rke2` can)",
        }),
    }
}

/// What [`restore`] may do.
#[derive(Clone, Copy, Debug, Default)]
pub struct RestoreOptions {
    /// Replace the cluster's state; without it nothing happens.
    pub force: bool,
    /// Accept a snapshot of another cluster, or of unknown origin.
    pub other_cluster: bool,
}

/// Replace the state of the kit's cluster, which must have one control plane,
/// with the snapshot at `path`. The etcd data from before stays on the node.
pub async fn restore(
    loaded: &LoadedKit,
    path: &Path,
    restore: RestoreOptions,
    opts: Options,
) -> Result<RestoreReport, ClusterError> {
    let p = match provider(loaded)? {
        Provider::Kubeadm(p) => p,
        other => {
            return Err(ClusterError::Unsupported {
                provider: loaded.kit.spec.cluster.provider_name(),
                what: match other {
                    Provider::Rke2(_) => {
                        "restore etcd snapshots: do it with RKE2's own commands, see \"Restoring on RKE2\" in doc/clusters.md"
                    }
                    _ => "restore etcd snapshots (only `kubeadm` can)",
                },
            });
        }
    };
    if !restore.force {
        return Err(ClusterError::RestoreForce(loaded.kit.metadata.name.clone()));
    }
    let file = SnapshotFile::open(path).await?;
    // Every control plane must answer: one left out could still hold the old
    // state.
    let is_cp = |n: &Node| n.has_role(Role::ControlPlane);
    let nodes = try_connect_nodes(loaded, opts.unknown_hosts, is_cp).await;
    let nodes = nodes.into_iter().collect::<Result<Vec<_>, _>>()?;
    let report = p.restore(&nodes, &file, restore.other_cluster).await?;

    // The restore is done: whatever fails from here on is only a warning.
    tracing::info!("restarting the kubelets");
    let all = try_connect_nodes(loaded, opts.unknown_hosts, |_| true).await;
    let mut nodes = Vec::new();
    for (node, n) in loaded.kit.spec.nodes.iter().zip(all) {
        match n {
            Ok(n) => nodes.push(n),
            Err(e) => {
                tracing::warn!(node = %node.name, error = %e, "the node cannot be reached: run `systemctl restart kubelet` on it, or pods may stay Terminating");
            }
        }
    }
    kiti_kubeadm::restart_kubelets(&nodes).await;
    Ok(report)
}

/// Those of the nodes `pick` selects that can be reached; an error when none
/// can.
async fn reachable(
    loaded: &LoadedKit,
    opts: Options,
    pick: impl Fn(&Node) -> bool,
) -> Result<Vec<ClusterNode>, ClusterError> {
    let mut up = Vec::new();
    let mut last = None;
    for r in try_connect_nodes(loaded, opts.unknown_hosts, pick).await {
        match r {
            Ok(n) => up.push(n),
            Err(e) => {
                tracing::warn!(error = %e, "a node cannot be reached");
                last = Some(e);
            }
        }
    }
    match last {
        Some(e) if up.is_empty() => Err(e.into()),
        _ => Ok(up),
    }
}

/// What a node kiti does not install (another architecture, a machine
/// prepared by hand) needs to join the kit's kubeadm or RKE2 cluster as a
/// worker, or with `control_plane` as a control-plane node (kubeadm: the
/// certificates are uploaded again over SSH on a control plane, so
/// `options` says how nodes are reached), named `node_name` (its host name
/// when `None`). kubeadm gets a fresh bootstrap token valid for `ttl`;
/// RKE2 the cluster's join token. A control plane that would leave an even
/// number of them gets the `cluster.quorum` warning. The result holds
/// secrets: for the user's eyes only.
pub async fn join_command(
    loaded: &LoadedKit,
    node_name: Option<&str>,
    ttl: std::time::Duration,
    control_plane: bool,
    options: Options,
) -> Result<kiti_nodes::JoinInstructions, ClusterError> {
    let provider = provider(loaded)?;
    let name = loaded.kit.spec.cluster.provider_name();
    let unsupported = |what| ClusterError::Unsupported {
        provider: name,
        what,
    };
    let mut j = match provider {
        Provider::Kubeadm(p) => {
            let access = kiti_day0::registry_access(loaded)?;
            let cps = if control_plane {
                Some(
                    connect_nodes(loaded, options.unknown_hosts)
                        .await?
                        .into_iter()
                        .filter(|n| n.node.has_role(kiti_api::v1alpha1::Role::ControlPlane))
                        .collect::<Vec<_>>(),
                )
            } else {
                None
            };
            p.join_command(&access, node_name, ttl, cps.as_deref())
                .await?
        }
        Provider::Rke2(p) => {
            let access = kiti_day0::registry_access(loaded)?;
            p.join_command(&access, &loaded.kit.spec.nodes, node_name, control_plane)?
        }
        Provider::Capi(_) => {
            return Err(unsupported(
                "join nodes it does not provision (Metal3 installs every node)",
            ));
        }
        Provider::Kind(_) | Provider::Existing(_) | Provider::Plugin(_) => {
            return Err(unsupported("print a join command"));
        }
    };
    if control_plane {
        let kube =
            kiti_kube::KubeClient::from_kubeconfig_file(&kubeconfig_path(loaded), None).await?;
        let nodes = kube.list("v1", "Node", None).await?.unwrap_or_default();
        let after = control_planes(&nodes, node_name) + 1;
        j.warnings.extend(quorum_warning(after));
    }
    Ok(j)
}

/// Control-plane Nodes of the cluster, without `rejoining` (a node of that
/// name joins again).
fn control_planes(nodes: &[kiti_kube::DynamicObject], rejoining: Option<&str>) -> usize {
    nodes
        .iter()
        .filter(|n| rejoining.is_none() || n.metadata.name.as_deref() != rejoining)
        .filter(|n| {
            n.metadata
                .labels
                .as_ref()
                .is_some_and(|l| l.contains_key("node-role.kubernetes.io/control-plane"))
        })
        .count()
}

/// The `cluster.quorum` warning of validation, for `control_planes` after
/// the join.
fn quorum_warning(control_planes: usize) -> Option<String> {
    (control_planes > 1 && control_planes.is_multiple_of(2)).then(|| {
        format!(
            "cluster.quorum: {control_planes} control-plane nodes after this join: an even count adds no etcd fault tolerance"
        )
    })
}

/// What [`fetch`] downloaded and mirrored.
#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchReport {
    pub provider: String,
    pub images: Vec<kiti_day0::MirroredImage>,
}

/// Download only (`cluster build --download-only`): cache every artifact
/// of the provider in the workspace and mirror every image it needs into
/// the Day-0 registry, touching no node, so that a later [`build`] works
/// with the Day-0 host offline.
pub async fn fetch(loaded: &LoadedKit) -> Result<FetchReport, ClusterError> {
    let provider = provider(loaded)?;
    let name = loaded.kit.spec.cluster.provider_name();
    let access = kiti_day0::registry_access(loaded)?;
    let images = match provider {
        Provider::Kind(k) => k.fetch(&access).await?,
        Provider::Rke2(p) => p.fetch(&access).await?,
        Provider::Kubeadm(p) => p.fetch(&access).await?,
        Provider::Capi(p) => p.fetch(&access).await?,
        Provider::Existing(_) | Provider::Plugin(_) => {
            return Err(ClusterError::Unsupported {
                provider: name,
                what: "download only (`--download-only`)",
            });
        }
    };
    Ok(FetchReport {
        provider: name.to_owned(),
        images,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, cp: bool) -> kiti_kube::DynamicObject {
        let labels = if cp {
            serde_json::json!({"node-role.kubernetes.io/control-plane": "true"})
        } else {
            serde_json::json!({})
        };
        serde_json::from_value(serde_json::json!({
            "apiVersion": "v1", "kind": "Node",
            "metadata": {"name": name, "labels": labels},
        }))
        .unwrap()
    }

    #[test]
    fn a_build_records_the_registries_its_nodes_know() {
        let d = tempfile::tempdir().unwrap();
        let run = d.path().join(".kiti/run");
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(run.join("mirrored-registries.json"), r#"["nvcr.io"]"#).unwrap();
        let kit = serde_json::json!({
            "apiVersion": "kiti.dev/v1alpha1", "kind": "Kit", "metadata": {"name": "t"},
            "spec": {
                "cluster": {"provider": "rke2"},
                "registry": {"backend": "external", "url": "https://registry.example:443",
                             "username": "u", "password": {"value": "p"}},
            }
        });
        let mut loaded = LoadedKit {
            kit: serde_json::from_value(kit).unwrap(),
            base_dir: d.path().to_owned(),
            sources: Vec::new(),
        };
        let access = kiti_day0::registry_access(&loaded).unwrap();
        let new = || access.registries_new_to_nodes().len();
        assert_eq!(new(), 1);
        record_registries(&access);
        assert_eq!(new(), 0);

        // A record that cannot be written only warns.
        let file = run.join("node-registries.json");
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        record_registries(&access);
        assert_eq!(new(), 1);
        std::fs::remove_dir(&file).unwrap();

        // Rebuilding a Cluster API cluster does not reach running machines.
        let shipped = |kit: &str| {
            let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/kits");
            let loaded = kiti_config::Loader::new().load(&dir.join(kit)).unwrap();
            loaded.kit.spec.cluster
        };
        let (rke2, capi) = (shipped("pxe.yaml"), shipped("capi-metal3.yaml"));
        for (c, outcome, want) in [
            (&rke2, ClusterOutcome::Changed, true),
            (&rke2, ClusterOutcome::Unchanged, true),
            (&capi, ClusterOutcome::Created, true),
            (&capi, ClusterOutcome::Changed, false),
            (&capi, ClusterOutcome::Unchanged, false),
        ] {
            assert_eq!(nodes_configured(c, outcome), want, "{outcome:?}");
        }

        // Before an interrupted build of another cluster nothing is certain.
        record_registries(&access);
        before_build(&loaded, &access);
        assert_eq!(new(), 1);

        // The first machines were given nvcr.io. A registry mirrored before
        // the interrupted build is run again is still new to them.
        loaded.kit.spec.cluster = capi;
        before_build(&loaded, &access);
        assert_eq!(new(), 0);
        std::fs::write(
            run.join("mirrored-registries.json"),
            r#"["nvcr.io", "registry.gitlab.com"]"#,
        )
        .unwrap();
        let access = kiti_day0::registry_access(&loaded).unwrap();
        before_build(&loaded, &access);
        assert_eq!(
            Vec::from_iter(access.registries_new_to_nodes()),
            ["registry.gitlab.com"]
        );
    }

    #[test]
    fn the_kits_kubernetes_version() {
        use serde_json::json;

        let version =
            |v: serde_json::Value| kubernetes_version(&serde_json::from_value(v).unwrap()).unwrap();
        assert_eq!(
            version(json!({"provider": "kind", "version": "1.35"})).as_deref(),
            Some("v1.35.8")
        );
        assert_eq!(
            version(json!({"provider": "kind"})).as_deref(),
            Some(kiti_kind::NODE_IMAGES[0].0)
        );
        assert_eq!(
            version(json!({"provider": "kubeadm"})).as_deref(),
            Some("v1.35.12")
        );
        assert_eq!(
            version(json!({"provider": "rke2", "version": "v1.34.13+rke2r1"})).as_deref(),
            Some("v1.34.13+rke2r1")
        );
        assert_eq!(
            version(json!({"provider": "existing", "kubeconfig": {"file": "k"}})),
            None
        );
    }

    #[test]
    fn unpinned_versions_are_findings() {
        use serde_json::json;

        let check = |v: serde_json::Value| check_version(&serde_json::from_value(v).unwrap());
        for cluster in [
            json!({"provider": "kind", "version": "v1.99.0"}),
            json!({"provider": "kubeadm", "version": "v1.99.0"}),
            json!({"provider": "rke2", "version": "v1.99.0+rke2r1"}),
        ] {
            let f = check(cluster.clone()).expect("a finding");
            assert_eq!(f.code, "cluster.version-unsupported", "{cluster}");
            assert!(f.message.contains("v1.99.0"), "{}", f.message);
            assert!(f.message.contains("v1.35."), "{}", f.message);
        }
        assert_eq!(check(json!({"provider": "kubeadm"})), None);
        assert_eq!(check(json!({"provider": "kind", "version": "1.35"})), None);
    }

    #[test]
    fn an_even_control_plane_count_warns_like_validation() {
        let nodes = [node("cp-1", true), node("w-1", false), node("cp-2", true)];
        assert_eq!(control_planes(&nodes, None), 2);
        assert_eq!(control_planes(&nodes, Some("cp-2")), 1);
        assert_eq!(control_planes(&nodes, Some("w-1")), 2);
        assert_eq!(quorum_warning(1), None);
        assert_eq!(quorum_warning(3), None);
        let w = quorum_warning(2).unwrap();
        assert!(
            w.starts_with("cluster.quorum: 2 control-plane nodes"),
            "{w}"
        );
        assert!(quorum_warning(4).is_some());
    }
}

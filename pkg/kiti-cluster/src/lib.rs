// SPDX-License-Identifier: Apache-2.0
//! Cluster lifecycle (`build`, `join`, `remove`), dispatched to the kit's
//! provider. Every provider makes nodes pull through the Day-0 registry and
//! stores the admin kubeconfig at [`kubeconfig_path`].

use std::path::PathBuf;

use kiti_api::v1alpha1::Cluster;
use kiti_capi::Capi;
use kiti_config::LoadedKit;
use kiti_core::Workspace;
use kiti_kind::{BuildOutcome, Kind};
use kiti_kubeadm::Kubeadm;
use kiti_nodes::{ClusterNode, ClusterOutcome, ClusterReport, UnknownHosts, connect_nodes};
use kiti_rke2::Rke2;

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

/// The admin kubeconfig of the kit's cluster (`.kiti/run/kubeconfig`).
pub fn kubeconfig_path(loaded: &LoadedKit) -> PathBuf {
    kiti_nodes::kubeconfig::path(&Workspace::new(&loaded.base_dir))
}

enum Provider {
    Kind(Kind),
    Rke2(Rke2),
    Kubeadm(Kubeadm),
    Capi(Box<Capi>),
}

fn provider(loaded: &LoadedKit) -> Result<Provider, ClusterError> {
    Ok(match &loaded.kit.spec.cluster {
        Cluster::Kind(_) => Provider::Kind(Kind::for_kit(loaded)?),
        Cluster::Rke2(_) => Provider::Rke2(Rke2::for_kit(loaded)?),
        Cluster::Kubeadm(_) => Provider::Kubeadm(Kubeadm::for_kit(loaded)?),
        Cluster::Capi(_) => Provider::Capi(Box::new(Capi::for_kit(loaded)?)),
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
    let access = kiti_day0::registry_access(loaded)?;
    match provider(loaded)? {
        Provider::Kind(k) => {
            let r = k.build(&access).await?;
            Ok(ClusterReport {
                cluster: r.cluster,
                provider: "kind".into(),
                outcome: match r.outcome {
                    BuildOutcome::Created => ClusterOutcome::Created,
                    BuildOutcome::Unchanged => ClusterOutcome::Unchanged,
                },
                version: r.node_image,
                kubeconfig: Some(r.kubeconfig),
                nodes: Vec::new(),
            })
        }
        Provider::Rke2(p) => Ok(p.build(&access, &nodes(loaded, opts).await?, &[]).await?),
        Provider::Kubeadm(p) => Ok(p.build(&access, &nodes(loaded, opts).await?, &[]).await?),
        Provider::Capi(p) => Ok(Box::pin(p.build(&access, &[])).await?),
    }
}

/// Install and join only `names` (nodes of the kit).
pub async fn join(
    loaded: &LoadedKit,
    names: &[String],
    opts: Options,
) -> Result<ClusterReport, ClusterError> {
    check_names(loaded, names)?;
    let access = kiti_day0::registry_access(loaded)?;
    match provider(loaded)? {
        Provider::Kind(_) => Err(ClusterError::Unsupported {
            provider: "kind",
            what: "join nodes (change `workers` and build again)",
        }),
        Provider::Rke2(p) => Ok(p.build(&access, &nodes(loaded, opts).await?, names).await?),
        Provider::Kubeadm(p) => Ok(p.build(&access, &nodes(loaded, opts).await?, names).await?),
        Provider::Capi(p) => Ok(Box::pin(p.build(&access, names)).await?),
    }
}

/// Remove `names` from the cluster, or the whole cluster when empty.
pub async fn remove(
    loaded: &LoadedKit,
    names: &[String],
    opts: Options,
) -> Result<ClusterReport, ClusterError> {
    check_names(loaded, names)?;
    match provider(loaded)? {
        Provider::Kind(k) => {
            if !names.is_empty() {
                return Err(ClusterError::Unsupported {
                    provider: "kind",
                    what: "remove single nodes",
                });
            }
            let existed = k.remove().await?;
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
    }
}

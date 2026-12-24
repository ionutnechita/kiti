// SPDX-License-Identifier: Apache-2.0
//! Cluster lifecycle (`build`, `join`, `remove`), dispatched to the kit's
//! provider. Every provider kiti builds with makes nodes pull through the
//! Day-0 registry and stores the admin kubeconfig at [`kubeconfig_path`].
//! An `existing` cluster is only checked and recorded (see
//! [`kiti_service::ClusterAccess`]).

pub mod kubeconfig;

use std::path::PathBuf;

use kiti_api::v1alpha1::Cluster;
use kiti_capi::Capi;
use kiti_config::LoadedKit;
use kiti_core::Workspace;
use kiti_kind::{BuildOutcome, Kind};
use kiti_kubeadm::Kubeadm;
use kiti_nodes::{ClusterNode, ClusterOutcome, ClusterReport, UnknownHosts, connect_nodes};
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

    #[error("the cluster runs {actual}, the kit expects {expected}")]
    #[diagnostic(
        code(kiti::cluster::existing_version),
        help("fix `spec.cluster.version`, or drop it")
    )]
    ExistingVersion { expected: String, actual: String },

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
}

fn provider(loaded: &LoadedKit) -> Result<Provider, ClusterError> {
    Ok(match &loaded.kit.spec.cluster {
        Cluster::Kind(_) => Provider::Kind(Kind::for_kit(loaded)?),
        Cluster::Rke2(_) => Provider::Rke2(Rke2::for_kit(loaded)?),
        Cluster::Kubeadm(_) => Provider::Kubeadm(Kubeadm::for_kit(loaded)?),
        Cluster::Capi(_) => Provider::Capi(Box::new(Capi::for_kit(loaded)?)),
        Cluster::Existing(e) => Provider::Existing(e.version.clone()),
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
    if let Provider::Existing(v) = &provider {
        return build_existing(loaded, v.as_deref()).await;
    }
    let access = kiti_day0::registry_access(loaded)?;
    match provider {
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
        Provider::Existing(_) => unreachable!("handled above"),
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
        Provider::Existing(_) => Err(ClusterError::Unsupported {
            provider: "existing",
            what: "join nodes (it is managed elsewhere)",
        }),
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
        Provider::Existing(_) => {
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

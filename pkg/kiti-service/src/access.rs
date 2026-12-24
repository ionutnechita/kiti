// SPDX-License-Identifier: Apache-2.0
//! How kiti reaches the kit's cluster.
//!
//! Clusters kiti builds leave their admin kubeconfig in the workspace
//! (`.kiti/run/kubeconfig`). An `existing` cluster is reached through the
//! kit's kubeconfig reference, resolved on every use; `kiti cluster build`
//! records it (server and version, no credentials) and `kiti cluster
//! remove` forgets it.

use std::path::{Path, PathBuf};

use kiti_api::v1alpha1::Cluster;
use kiti_config::LoadedKit;
use kiti_core::{SecretRef, Workspace};
use kiti_kube::KubeClient;
use secrecy::{ExposeSecret as _, SecretString};
use serde::{Deserialize, Serialize};

use crate::ServiceError;

/// File name, in the run directory, of an existing cluster's record.
const RECORD: &str = "existing-cluster.json";

/// The kit's cluster, as kiti reaches it.
#[derive(Clone, Debug)]
pub enum ClusterAccess {
    /// A cluster kiti built: the admin kubeconfig in the workspace.
    Workspace(PathBuf),
    /// `provider: existing`.
    Existing {
        kubeconfig: SecretRef,
        /// Relative `file:` references resolve against it.
        base_dir: PathBuf,
        context: Option<String>,
        /// Where `cluster build` records it.
        record: PathBuf,
    },
}

/// What `cluster build` records about an existing cluster.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExistingRecord {
    /// API server URL of the context used.
    pub server: String,
    /// Context name.
    pub context: String,
    /// Kubernetes version the server reported.
    pub version: String,
}

impl ClusterAccess {
    pub fn for_kit(loaded: &LoadedKit) -> Self {
        let run = Workspace::new(&loaded.base_dir).run_dir();
        match &loaded.kit.spec.cluster {
            Cluster::Existing(e) => Self::Existing {
                kubeconfig: e.kubeconfig.clone(),
                base_dir: loaded.base_dir.clone(),
                context: e.context.clone(),
                record: run.join(RECORD),
            },
            _ => Self::Workspace(run.join("kubeconfig")),
        }
    }

    /// Whether the cluster was built (or, for `existing`, recorded).
    pub fn is_available(&self) -> bool {
        match self {
            Self::Workspace(p) => p.exists(),
            Self::Existing { record, .. } => record.exists(),
        }
    }

    /// Human description: the kubeconfig path, or the reference.
    pub fn describe(&self) -> String {
        match self {
            Self::Workspace(p) => p.display().to_string(),
            Self::Existing {
                kubeconfig,
                context,
                ..
            } => match context {
                Some(c) => format!("{kubeconfig} (context {c})"),
                None => kubeconfig.to_string(),
            },
        }
    }

    /// Context to use; `None` means the kubeconfig's current context.
    pub fn context(&self) -> Option<&str> {
        match self {
            Self::Workspace(_) => None,
            Self::Existing { context, .. } => context.as_deref(),
        }
    }

    /// The kubeconfig YAML, read now.
    pub fn kubeconfig(&self) -> Result<SecretString, ServiceError> {
        match self {
            Self::Workspace(p) => {
                std::fs::read_to_string(p)
                    .map(SecretString::from)
                    .map_err(|source| ServiceError::Io {
                        path: p.clone(),
                        source,
                    })
            }
            Self::Existing {
                kubeconfig,
                base_dir,
                ..
            } => kubeconfig
                .resolve(base_dir)
                .map_err(|source| ServiceError::Kubeconfig {
                    what: kubeconfig.to_string(),
                    source,
                }),
        }
    }

    /// A client for the cluster. Fails when it was not built (recorded).
    pub async fn client(&self) -> Result<KubeClient, ServiceError> {
        if !self.is_available() {
            return Err(ServiceError::NoCluster(self.describe()));
        }
        self.connect().await
    }

    /// A client, whether or not the cluster was built or recorded.
    pub async fn connect(&self) -> Result<KubeClient, ServiceError> {
        match self {
            Self::Workspace(p) => Ok(KubeClient::from_kubeconfig_file(p, None).await?),
            Self::Existing { context, .. } => {
                let yaml = self.kubeconfig()?;
                Ok(
                    KubeClient::from_kubeconfig_yaml(yaml.expose_secret(), context.as_deref())
                        .await?,
                )
            }
        }
    }

    /// The record of an existing cluster; `None` for other providers or
    /// before `cluster build`.
    pub fn record(&self) -> Result<Option<ExistingRecord>, ServiceError> {
        let Self::Existing { record, .. } = self else {
            return Ok(None);
        };
        match std::fs::read(record) {
            Ok(b) => serde_json::from_slice(&b)
                .map(Some)
                .map_err(|e| ServiceError::Record {
                    path: record.clone(),
                    message: e.to_string(),
                }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(ServiceError::Io {
                path: record.clone(),
                source,
            }),
        }
    }

    /// Store the record of an existing cluster (no credentials in it).
    pub fn save_record(&self, r: &ExistingRecord) -> Result<(), ServiceError> {
        let Self::Existing { record, .. } = self else {
            return Ok(());
        };
        let io = |path: &Path| {
            let path = path.to_owned();
            move |source| ServiceError::Io { path, source }
        };
        if let Some(dir) = record.parent() {
            std::fs::create_dir_all(dir).map_err(io(dir))?;
        }
        let data = serde_json::to_vec_pretty(r).expect("record serializes");
        kiti_core::fs::write_atomic(record, &data, kiti_core::fs::MODE_PUBLIC).map_err(io(record))
    }

    /// Forget an existing cluster. Returns whether it was recorded.
    pub fn forget(&self) -> Result<bool, ServiceError> {
        let Self::Existing { record, .. } = self else {
            return Ok(false);
        };
        match std::fs::remove_file(record) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(source) => Err(ServiceError::Io {
                path: record.clone(),
                source,
            }),
        }
    }
}

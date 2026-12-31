// SPDX-License-Identifier: Apache-2.0
use std::{path::PathBuf, time::Duration};

/// An object that a wait gave up on, with the reason it was not ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotReady {
    /// Human-readable object reference (`apps/v1 Deployment demo/web`).
    pub object: String,
    /// Why the object is not ready yet (conditions, replica counts, messages).
    pub reason: String,
}

/// Errors from the Kubernetes client layer.
#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum KubeError {
    #[error("cannot read kubeconfig `{}`", path.display())]
    #[diagnostic(code(kiti::kube::kubeconfig_read))]
    KubeconfigRead {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid kubeconfig{}", source_name.as_deref().map(|s| format!(" `{s}`")).unwrap_or_default())]
    #[diagnostic(
        code(kiti::kube::kubeconfig),
        help("check the context name and that the kubeconfig has a cluster, user and server URL")
    )]
    Kubeconfig {
        source_name: Option<String>,
        #[source]
        source: kube::config::KubeconfigError,
    },

    #[error("cannot build a Kubernetes client")]
    #[diagnostic(code(kiti::kube::client))]
    Client {
        #[source]
        source: kube::Error,
    },

    #[error("Kubernetes API request `{op}` on `{target}` failed")]
    #[diagnostic(code(kiti::kube::api))]
    Api {
        op: &'static str,
        target: String,
        #[source]
        source: kube::Error,
    },

    #[error("API discovery failed")]
    #[diagnostic(code(kiti::kube::discovery))]
    Discovery {
        #[source]
        source: kube::Error,
    },

    #[error("invalid manifest `{source_name}` (document {document}): {reason}")]
    #[diagnostic(code(kiti::kube::manifest))]
    Manifest {
        source_name: String,
        document: usize,
        reason: String,
    },

    #[error("invalid object {object}: {reason}")]
    #[diagnostic(code(kiti::kube::invalid_object))]
    InvalidObject { object: String, reason: String },

    #[error("the server does not know kind `{kind}` in `{api_version}`")]
    #[diagnostic(
        code(kiti::kube::unknown_kind),
        help("install the CustomResourceDefinition first, or apply it in the same batch")
    )]
    UnknownKind { api_version: String, kind: String },

    #[error("invalid inventory name `{name}`: {reason}")]
    #[diagnostic(code(kiti::kube::inventory_name))]
    InventoryName { name: String, reason: &'static str },

    #[error("inventory record `{namespace}/{name}` is corrupt: {reason}")]
    #[diagnostic(
        code(kiti::kube::inventory_corrupt),
        help("inspect the ConfigMap; deleting it makes kiti forget (not delete) the objects")
    )]
    InventoryCorrupt {
        namespace: String,
        name: String,
        reason: String,
    },

    #[error(
        "cannot tell whether namespace `{namespace}` holds objects to keep: listing {kind} failed: {reason}"
    )]
    #[diagnostic(
        code(kiti::kube::namespace_check),
        help(
            "nothing was deleted; allow the kubeconfig's user to list every kind in the namespace, or repair the API that serves this one (`kubectl get apiservices`), then run the command again"
        )
    )]
    NamespaceCheck {
        namespace: String,
        kind: String,
        reason: String,
    },

    #[error("cannot read the custom resources of CRD `{name}`: {reason}")]
    #[diagnostic(
        code(kiti::kube::crd_instances),
        help(
            "nothing was deleted; repair what the reason or the CRD's conditions (`kubectl describe crd`) say, then run the command again; deleting the CRD by hand instead destroys all its custom resources, in every namespace"
        )
    )]
    CrdInstances { name: String, reason: String },

    #[error(
        "timed out after {timeout:?} waiting for {what}; not ready:\n{}",
        format_pending(pending)
    )]
    #[diagnostic(
        code(kiti::kube::wait_timeout),
        help("inspect the objects above (`kubectl describe`) and their pod logs")
    )]
    WaitTimeout {
        what: String,
        timeout: Duration,
        pending: Vec<NotReady>,
    },

    #[error("{object} failed: {reason}")]
    #[diagnostic(code(kiti::kube::wait_failed))]
    WaitFailed { object: String, reason: String },

    #[error("cancelled while waiting for {what}")]
    #[diagnostic(code(kiti::kube::cancelled))]
    Cancelled { what: String },

    #[error("Secret `{namespace}/{name}` has no key `{key}`")]
    #[diagnostic(code(kiti::kube::secret_key))]
    SecretKey {
        namespace: String,
        name: String,
        key: String,
    },
}

fn format_pending(pending: &[NotReady]) -> String {
    pending
        .iter()
        .map(|p| format!("  - {}: {}", p.object, p.reason))
        .collect::<Vec<_>>()
        .join("\n")
}

impl KubeError {
    /// Whether the API server refused the credentials (401) or the request
    /// (403): asking again will not help.
    pub fn is_denied(&self) -> bool {
        matches!(
            self,
            Self::Api { source: kube::Error::Api(s), .. }
            | Self::Discovery { source: kube::Error::Api(s) }
                if matches!(s.code, 401 | 403)
        )
    }

    /// The message with its cause, on one line.
    pub fn with_cause(&self) -> String {
        match std::error::Error::source(self) {
            Some(cause) => format!("{self}: {cause}"),
            None => self.to_string(),
        }
    }

    pub(crate) fn api(
        op: &'static str,
        target: impl std::fmt::Display,
        source: kube::Error,
    ) -> Self {
        Self::Api {
            op,
            target: target.to_string(),
            source,
        }
    }
}

/// `true` when `err` is an API "404 Not Found".
pub(crate) fn is_not_found(err: &kube::Error) -> bool {
    matches!(err, kube::Error::Api(s) if s.code == 404)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_lists_pending_objects() {
        let err = KubeError::WaitTimeout {
            what: "2 objects".into(),
            timeout: Duration::from_secs(5),
            pending: vec![
                NotReady {
                    object: "apps/v1 Deployment demo/web".into(),
                    reason: "1 of 2 updated replicas available".into(),
                },
                NotReady {
                    object: "batch/v1 Job demo/migrate".into(),
                    reason: "active 1, succeeded 0".into(),
                },
            ],
        };
        let msg = err.to_string();
        assert!(msg.contains("timed out after 5s waiting for 2 objects"));
        assert!(msg.contains("  - apps/v1 Deployment demo/web: 1 of 2 updated replicas available"));
        assert!(msg.contains("  - batch/v1 Job demo/migrate: active 1, succeeded 0"));
    }
}

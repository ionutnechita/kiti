// SPDX-License-Identifier: Apache-2.0
use std::path::PathBuf;

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
#[non_exhaustive]
pub enum ServiceError {
    #[error("cannot read {}", path.display())]
    #[diagnostic(code(kiti::service::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("catalog {origin}: {message}")]
    #[diagnostic(code(kiti::service::catalog))]
    Catalog { origin: String, message: String },

    #[error("service `{0}` is in no catalog")]
    #[diagnostic(code(kiti::service::unknown), help("see `kiti service list`"))]
    Unknown(String),

    #[error("service `{name}` has no version `{version}`")]
    #[diagnostic(code(kiti::service::version), help("available: {available}"))]
    UnknownVersion {
        name: String,
        version: String,
        available: String,
    },

    #[error("service `{service}` depends on `{dependency}`, which is not selected")]
    #[diagnostic(
        code(kiti::service::dependency),
        help("add `{dependency}` to `spec.services.selected`")
    )]
    MissingDependency { service: String, dependency: String },

    #[error("service `{service}` is needed by `spec.extensions` but disabled")]
    #[diagnostic(
        code(kiti::service::extension),
        help("remove `enabled: false` for `{service}` or the extension that needs it")
    )]
    ExtensionNeedsService { service: String },

    #[error("dependency cycle among services: {0}")]
    #[diagnostic(code(kiti::service::cycle))]
    Cycle(String),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Artifact(#[from] kiti_artifact::ArtifactError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Helm(#[from] kiti_helm::Error),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Day0(#[from] kiti_day0::Day0Error),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Oci(#[from] kiti_oci::OciError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Kube(#[from] kiti_kube::KubeError),

    #[error("hook {hook} failed: {reason}")]
    #[diagnostic(code(kiti::service::hook), help("inspect the hook's pod logs"))]
    HookFailed { hook: String, reason: String },

    #[error("cancelled")]
    #[diagnostic(code(kiti::service::cancelled))]
    Cancelled,

    #[error("service catalogs from URLs are not supported yet: {0}")]
    #[diagnostic(
        code(kiti::service::remote_catalog),
        help("download the catalog and reference it by path")
    )]
    RemoteCatalog(String),
}

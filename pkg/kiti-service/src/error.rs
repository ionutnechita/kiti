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

    #[error("values file {}: {message}", path.display())]
    #[diagnostic(code(kiti::service::values_file))]
    ValuesFile { path: PathBuf, message: String },

    #[error("service `{service}`, values at `{path}`: {message}")]
    #[diagnostic(
        code(kiti::service::values_secret),
        help("a secret placeholder is `{{kitiSecret: {{env: NAME}}}}` (or `file:`, `value:`)")
    )]
    ValuesSecret {
        service: String,
        path: String,
        message: String,
    },

    #[error("cannot read the cluster's kubeconfig ({what})")]
    #[diagnostic(code(kiti::service::kubeconfig))]
    Kubeconfig {
        what: String,
        #[source]
        source: kiti_core::SecretError,
    },

    #[error("the kit's cluster is not built yet ({0})")]
    #[diagnostic(
        code(kiti::service::no_cluster),
        help("run `kiti cluster build` first")
    )]
    NoCluster(String),

    #[error("invalid cluster record {}: {message}", path.display())]
    #[diagnostic(code(kiti::service::record), help("run `kiti cluster build` again"))]
    Record { path: PathBuf, message: String },

    #[error("service `{service}`, executor `{stage}`: {message}")]
    #[diagnostic(code(kiti::service::executor))]
    Executor {
        service: String,
        stage: &'static str,
        message: String,
    },

    #[error("pinning the chart: {0}")]
    #[diagnostic(code(kiti::service::pin))]
    Pin(String),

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

    #[error("service `{service}` does not run on `{provider}` clusters (only {supported})")]
    #[diagnostic(code(kiti::service::provider))]
    Provider {
        service: String,
        provider: String,
        supported: String,
    },

    #[error("service `{service}` has certificates (`tls`) but cert-manager is disabled")]
    #[diagnostic(
        code(kiti::service::tls),
        help("remove `enabled: false` for `cert-manager` or the service's `tls`")
    )]
    TlsNeedsCertManager { service: String },

    #[error("the workspace has no CA for the `kiti-ca` issuer")]
    #[diagnostic(code(kiti::service::no_ca), help("run `kiti init` first"))]
    NoCa,

    #[error(transparent)]
    #[diagnostic(transparent)]
    Pki(#[from] kiti_pki::PkiError),

    #[error("service `{service}`: catalog patch for {target}: {message}")]
    #[diagnostic(code(kiti::service::patch))]
    Patch {
        service: String,
        target: String,
        message: String,
    },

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
    Template(#[from] kiti_template::TemplateError),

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
    #[diagnostic(
        code(kiti::service::hook),
        help(
            "inspect the hook's pod logs. A failed Job that its delete policy leaves in place fails the next deploy too: delete it first"
        )
    )]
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

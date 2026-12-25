// SPDX-License-Identifier: Apache-2.0
use std::path::PathBuf;

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
#[non_exhaustive]
pub enum CapiError {
    #[error("the kit's cluster provider is `{0}`, not `capi`")]
    #[diagnostic(code(kiti::capi::provider))]
    NotThisProvider(&'static str),

    #[error("RKE2 {requested} is not supported")]
    #[diagnostic(code(kiti::capi::version), help("supported: {supported}"))]
    UnsupportedVersion {
        requested: String,
        supported: String,
    },

    #[error("node `{node}` has no `{field}`, which Metal3 needs")]
    #[diagnostic(code(kiti::capi::node))]
    NodeField { node: String, field: &'static str },

    #[error("node `{node}`: `ssh.key`: {reason}")]
    #[diagnostic(
        code(kiti::capi::login_key),
        help("the node's login user is created with this key's public half")
    )]
    LoginKey { node: String, reason: String },

    #[error("no node has role `control-plane`")]
    #[diagnostic(code(kiti::capi::no_control_plane))]
    NoControlPlane,

    #[error("the cluster `{0}` does not exist yet")]
    #[diagnostic(code(kiti::capi::no_cluster), help("run `kiti cluster build` first"))]
    NoCluster(String),

    #[error("removing {removing} of {servers} control-plane nodes would leave none")]
    #[diagnostic(
        code(kiti::capi::last_control_plane),
        help("remove the whole cluster with `kiti cluster remove`")
    )]
    LastControlPlane { servers: usize, removing: usize },

    #[error("removing {removing} of {servers} control-plane nodes at once would break etcd quorum")]
    #[diagnostic(code(kiti::capi::quorum), help("remove them one at a time"))]
    Quorum { servers: usize, removing: usize },

    #[error("{0} control-plane nodes: the RKE2 control-plane provider needs an odd number")]
    #[diagnostic(
        code(kiti::capi::even_control_planes),
        help("add or remove control-plane nodes two at a time")
    )]
    EvenControlPlanes(usize),

    #[error("{provider}: manifest needs variables without a value: {names}")]
    #[diagnostic(code(kiti::capi::variables))]
    Variables {
        provider: &'static str,
        names: String,
    },

    #[error("{provider}: image `{image}` is not pinned by digest")]
    #[diagnostic(
        code(kiti::capi::unpinned_image),
        help("add it to the image table in kiti-capi's providers.rs")
    )]
    UnpinnedImage {
        provider: &'static str,
        image: String,
    },

    #[error("{provider}: unexpected manifest: {reason}")]
    #[diagnostic(code(kiti::capi::manifest))]
    Manifest {
        provider: &'static str,
        reason: String,
    },

    #[error("node `{node}`: cannot read its SSH host key over the cluster API: {reason}")]
    #[diagnostic(
        code(kiti::capi::host_key),
        help(
            "the node's `/etc/ssh/ssh_host_ed25519_key.pub` is read by a pod in `kube-system`; run `kiti cluster build` again"
        )
    )]
    HostKey { node: String, reason: String },

    #[error("{object}: {reason}")]
    #[diagnostic(code(kiti::capi::failed))]
    Failed { object: String, reason: String },

    #[error("timed out after {after:?} waiting for {what}:\n{pending}")]
    #[diagnostic(
        code(kiti::capi::timeout),
        help(
            "the management cluster's kubeconfig is in `.kiti/run/capi/`; inspect the objects listed"
        )
    )]
    Timeout {
        what: String,
        after: std::time::Duration,
        pending: String,
    },

    #[error("Kubernetes API request `{op}` on `{target}` failed")]
    #[diagnostic(code(kiti::capi::api))]
    KubeApi {
        op: &'static str,
        target: String,
        #[source]
        source: kube::Error,
    },

    #[error("cannot access `{}`", path.display())]
    #[diagnostic(code(kiti::capi::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error(transparent)]
    #[diagnostic(transparent)]
    Secret(#[from] kiti_core::SecretError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Kube(#[from] kiti_kube::KubeError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Kind(#[from] kiti_kind::KindError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Ironic(#[from] kiti_ironic::IronicError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Day0(#[from] kiti_day0::Day0Error),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Artifact(#[from] kiti_artifact::ArtifactError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Rke2(#[from] kiti_rke2::Rke2Error),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Nodes(#[from] kiti_nodes::NodesError),
}

pub(crate) fn io(path: &std::path::Path) -> impl FnOnce(std::io::Error) -> CapiError + '_ {
    move |source| CapiError::Io {
        path: path.to_owned(),
        source,
    }
}

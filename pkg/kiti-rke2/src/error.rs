// SPDX-License-Identifier: Apache-2.0
use std::path::PathBuf;

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
#[non_exhaustive]
pub enum Rke2Error {
    #[error("the kit's cluster provider is `{0}`, not `rke2`")]
    #[diagnostic(code(kiti::rke2::provider))]
    NotThisProvider(&'static str),

    #[error("RKE2 {requested} is not supported")]
    #[diagnostic(code(kiti::rke2::version), help("supported: {supported}"))]
    UnsupportedVersion {
        requested: String,
        supported: String,
    },

    #[error("RKE2 {version} has no build for {arch}")]
    #[diagnostic(code(kiti::rke2::arch))]
    NoArtifact {
        version: &'static str,
        arch: &'static str,
    },

    #[error("[{node}] RKE2 {installed} is installed, the kit asks for {wanted}")]
    #[diagnostic(
        code(kiti::rke2::upgrade),
        help(
            "kiti does not upgrade RKE2 in place: set `spec.cluster.version: {installed}`, or remove the node (or cluster) and build again"
        )
    )]
    VersionMismatch {
        node: String,
        installed: String,
        wanted: &'static str,
    },

    #[error("no node has role `control-plane`")]
    #[diagnostic(code(kiti::rke2::no_control_plane))]
    NoControlPlane,

    #[error(
        "the cluster does not exist yet: `{0}` (the first control-plane node) is not running rke2-server"
    )]
    #[diagnostic(
        code(kiti::rke2::no_cluster),
        help("run `kiti cluster build` first, or include `{0}`")
    )]
    NoCluster(String),

    #[error(
        "`{0}` is the first control-plane node: the cluster and every join address depend on it"
    )]
    #[diagnostic(
        code(kiti::rke2::init_node),
        help("remove the whole cluster with `kiti cluster remove`")
    )]
    InitNode(String),

    #[error("removing {removing} of {servers} server nodes at once would break etcd quorum")]
    #[diagnostic(code(kiti::rke2::quorum), help("remove one server node at a time"))]
    Quorum { servers: usize, removing: usize },

    #[error("node `{0}` is not one of the kit's nodes")]
    #[diagnostic(code(kiti::rke2::unknown_node))]
    UnknownNode(String),

    #[error("[{node}] {unit} did not become active within {seconds}s; last log lines:\n{log}")]
    #[diagnostic(
        code(kiti::rke2::start),
        help("see `journalctl -u {unit}` on the node")
    )]
    NotStarted {
        node: String,
        unit: &'static str,
        seconds: u64,
        log: String,
    },

    #[error("installing RKE2 failed on {}:\n{}", failed.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", "), failed.iter().map(|(_, e)| format!("  - {e}")).collect::<Vec<_>>().join("\n"))]
    #[diagnostic(
        code(kiti::rke2::agents),
        help(
            "the installation went on for the other agents; fix these and run `kiti cluster build` again"
        )
    )]
    Agents { failed: Vec<(String, Rke2Error)> },

    #[error("[{0}] RKE2 did not write its kubeconfig")]
    #[diagnostic(code(kiti::rke2::kubeconfig))]
    NoKubeconfig(String),

    #[error("join token")]
    #[diagnostic(code(kiti::rke2::token))]
    Token(#[source] kiti_registry::RegistryError),

    #[error("I/O error on `{}`", path.display())]
    #[diagnostic(code(kiti::rke2::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error(transparent)]
    #[diagnostic(transparent)]
    Nodes(#[from] kiti_nodes::NodesError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Snapshot(#[from] kiti_nodes::SnapshotError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Day0(#[from] kiti_day0::Day0Error),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Kube(#[from] kiti_kube::KubeError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Artifact(#[from] kiti_artifact::ArtifactError),
}

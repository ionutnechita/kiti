// SPDX-License-Identifier: Apache-2.0
use std::path::PathBuf;

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
#[non_exhaustive]
pub enum KindError {
    #[error("the kit's cluster provider is `{0}`, not `kind`")]
    #[diagnostic(code(kiti::kind::provider))]
    NotKind(&'static str),

    #[error("Kubernetes {requested} is not available for KIND {kind}")]
    #[diagnostic(code(kiti::kind::version), help("supported: {supported}"))]
    UnsupportedVersion {
        requested: String,
        kind: &'static str,
        supported: String,
    },

    #[error("no `kind` build for this architecture ({0})")]
    #[diagnostic(code(kiti::kind::arch))]
    UnsupportedArch(&'static str),

    #[error("the registry at {0} is on a loopback address, which cluster nodes cannot reach")]
    #[diagnostic(
        code(kiti::kind::loopback_registry),
        help("set `spec.host.address` to an address of this host on a real interface")
    )]
    LoopbackRegistry(String),

    #[error("cluster `{0}` exists with a different configuration")]
    #[diagnostic(
        code(kiti::kind::config_changed),
        help("KIND clusters cannot be changed in place: `kiti cluster remove`, then build again")
    )]
    ConfigChanged(String),

    #[error("creating cluster `{0}` was interrupted (or is still going on): it may be incomplete")]
    #[diagnostic(
        code(kiti::kind::interrupted),
        help("when no other `kiti cluster build` runs: `kiti cluster remove`, then build again")
    )]
    Interrupted(String),

    #[error("cluster `{0}` exists but was not created by kiti in this workspace")]
    #[diagnostic(
        code(kiti::kind::foreign),
        help("delete it with `kind delete cluster --name {0}` or rename the kit")
    )]
    Foreign(String),

    #[error("`{}` cannot be mounted into the nodes: it holds or is inside the workspace state", .0.display())]
    #[diagnostic(
        code(kiti::kind::mount),
        help("mount a directory outside `.kiti` that does not contain it")
    )]
    MountWorkspace(PathBuf),

    #[error("I/O error on `{}`", path.display())]
    #[diagnostic(code(kiti::kind::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("rendering the KIND configuration")]
    #[diagnostic(code(kiti::kind::config))]
    Config(#[source] serde_norway::Error),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Exec(#[from] kiti_exec::ExecError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Artifact(#[from] kiti_artifact::ArtifactError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Day0(#[from] kiti_day0::Day0Error),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Container(#[from] kiti_container::ContainerError),
}

pub(crate) fn io(path: &std::path::Path) -> impl FnOnce(std::io::Error) -> KindError + '_ {
    move |source| KindError::Io {
        path: path.to_owned(),
        source,
    }
}

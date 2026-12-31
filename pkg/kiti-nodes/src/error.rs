// SPDX-License-Identifier: Apache-2.0
use std::path::PathBuf;

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum NodesError {
    #[error("[{node}] unsupported architecture `{arch}`")]
    #[diagnostic(
        code(kiti::nodes::arch),
        help("supported: x86_64 (amd64) and aarch64 (arm64)")
    )]
    Arch { node: String, arch: String },

    #[error("[{node}] {what} did not happen within {seconds}s")]
    #[diagnostic(code(kiti::nodes::timeout))]
    Timeout {
        node: String,
        what: String,
        seconds: u64,
    },

    #[error("[{node}] cannot tell whether `{path}` exists")]
    #[diagnostic(
        code(kiti::nodes::unclear),
        help("check that the node's user can run commands with `sudo -n`, then try again")
    )]
    Unclear { node: String, path: String },

    #[error("I/O error on `{}`", path.display())]
    #[diagnostic(code(kiti::nodes::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("[{node}] cannot set up time synchronisation: {reason}")]
    #[diagnostic(
        code(kiti::nodes::ntp),
        help(
            "install chrony or systemd-timesyncd in the node image; nodes without a package repository cannot install it"
        )
    )]
    NoTimeSync { node: String, reason: String },

    #[error("kubeconfig: {0}")]
    #[diagnostic(code(kiti::nodes::kubeconfig))]
    Kubeconfig(String),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Exec(#[from] kiti_exec::ExecError),
}

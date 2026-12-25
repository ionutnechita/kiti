// SPDX-License-Identifier: Apache-2.0
use std::path::PathBuf;

/// Errors of the operations this crate shares with the CLI
/// ([`pki`](crate::pki), [`image`](crate::image)).
#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum OpsError {
    #[error("the workspace has no CA yet: run `kiti init` first")]
    #[diagnostic(code(kiti::plugins::no_ca))]
    NoCa,

    #[error("cannot use `{}`", path.display())]
    #[diagnostic(code(kiti::plugins::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error(transparent)]
    #[diagnostic(transparent)]
    Pki(#[from] kiti_pki::PkiError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Day0(#[from] kiti_day0::Day0Error),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Container(#[from] kiti_container::ContainerError),
}

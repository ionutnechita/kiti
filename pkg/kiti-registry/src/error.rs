// SPDX-License-Identifier: Apache-2.0
use std::path::PathBuf;

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
#[non_exhaustive]
pub enum RegistryError {
    #[error("I/O error on `{}`", path.display())]
    #[diagnostic(code(kiti::registry::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error(transparent)]
    #[diagnostic(transparent)]
    Secret(#[from] kiti_core::SecretError),

    #[error("cannot hash registry password")]
    #[diagnostic(code(kiti::registry::hash))]
    Hash(#[source] bcrypt::BcryptError),

    #[error("invalid registry CA certificate")]
    #[diagnostic(code(kiti::registry::ca))]
    Ca(#[source] reqwest::Error),

    #[error("registry at {url} is not ready after {waited:?}: {last}")]
    #[diagnostic(
        code(kiti::registry::not_ready),
        help("check the registry container logs (`docker logs <name>`) and that the port is free")
    )]
    NotReady {
        url: String,
        waited: std::time::Duration,
        last: String,
    },
}

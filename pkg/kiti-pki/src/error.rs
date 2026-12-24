// SPDX-License-Identifier: Apache-2.0
//! Errors returned by this crate.

use std::path::PathBuf;

use miette::Diagnostic;
use thiserror::Error;
use time::OffsetDateTime;

const ROTATE_HELP: &str = "kiti never replaces a CA implicitly; restore the original files or \
                           rotate the CA explicitly (this invalidates every issued certificate)";

/// Errors from PKI operations.
#[derive(Debug, Error, Diagnostic)]
#[non_exhaustive]
pub enum PkiError {
    #[error("cannot access `{}`", path.display())]
    #[diagnostic(code(kiti::pki::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("CA in `{}` is incomplete: `{missing}` is missing", dir.display())]
    #[diagnostic(code(kiti::pki::ca_incomplete), help("{}", ROTATE_HELP))]
    CaIncomplete { dir: PathBuf, missing: &'static str },

    #[error("CA file `{}` is unusable: {reason}", path.display())]
    #[diagnostic(code(kiti::pki::ca_corrupt), help("{}", ROTATE_HELP))]
    CaCorrupt { path: PathBuf, reason: String },

    #[error("CA key `{}` does not match certificate `{}`", key.display(), cert.display())]
    #[diagnostic(code(kiti::pki::ca_key_mismatch), help("{}", ROTATE_HELP))]
    CaKeyMismatch { cert: PathBuf, key: PathBuf },

    #[error("CA certificate `{}` expired at {not_after}", path.display())]
    #[diagnostic(code(kiti::pki::ca_expired), help("{}", ROTATE_HELP))]
    CaExpired {
        path: PathBuf,
        not_after: OffsetDateTime,
    },

    #[error("certificate `{}` is not a CA (needs CA:true and keyCertSign)", path.display())]
    #[diagnostic(code(kiti::pki::not_ca), help("{}", ROTATE_HELP))]
    NotCa { path: PathBuf },

    #[error("CA certificate `{}` cannot sign intermediate CAs (path length 0)", path.display())]
    #[diagnostic(
        code(kiti::pki::ca_path_len),
        help(
            "CAs created by kiti before this version allow no intermediates; {}",
            ROTATE_HELP
        )
    )]
    CaPathLen { path: PathBuf },

    #[error("the workspace already has a different CA (`{}`)", path.display())]
    #[diagnostic(
        code(kiti::pki::ca_differs),
        help(
            "`kiti pki rotate --ca` replaces it with the kit's CA (nodes must then trust the new one)"
        )
    )]
    CaDiffers { path: PathBuf },

    #[error("cannot use the certificate for `{name}`: {reason}")]
    #[diagnostic(code(kiti::pki::leaf_import))]
    LeafImport { name: String, reason: String },

    #[error("invalid certificate bundle name {name:?}: {reason}")]
    #[diagnostic(
        code(kiti::pki::invalid_name),
        help("use lowercase letters, digits, `.`, `_` and `-`, starting with a letter or digit")
    )]
    InvalidName { name: String, reason: &'static str },

    #[error("invalid certificate options: {0}")]
    #[diagnostic(code(kiti::pki::invalid_options))]
    InvalidOptions(String),

    #[error("certificate generation failed")]
    #[diagnostic(code(kiti::pki::generate))]
    Generate(#[from] rcgen::Error),

    #[error("the system random number generator failed")]
    #[diagnostic(code(kiti::pki::random))]
    Random,

    #[error("cannot parse {what}: {reason}")]
    #[diagnostic(code(kiti::pki::parse))]
    Parse { what: &'static str, reason: String },

    #[error("TLS configuration failed")]
    #[diagnostic(code(kiti::pki::tls))]
    Tls(#[from] rustls::Error),

    #[error("client certificate verifier configuration failed")]
    #[diagnostic(code(kiti::pki::tls))]
    ClientVerifier(#[from] rustls::server::VerifierBuilderError),
}

/// Result alias for this crate.
pub type Result<T, E = PkiError> = std::result::Result<T, E>;

pub(crate) fn io_err(path: impl Into<PathBuf>) -> impl FnOnce(std::io::Error) -> PkiError {
    let path = path.into();
    move |source| PkiError::Io { path, source }
}

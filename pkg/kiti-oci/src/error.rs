// SPDX-License-Identifier: Apache-2.0
//! Errors returned by this crate.
//!
//! URLs carried in errors are always redacted (see
//! [`kiti_artifact::redact_url`]); transport errors are stripped of their URL
//! before being stored. Credentials and tokens never appear in errors.

use std::path::PathBuf;

use miette::Diagnostic;
use thiserror::Error;

/// Errors from reference parsing, registry requests, copies and pulls.
#[derive(Debug, Error, Diagnostic)]
#[non_exhaustive]
pub enum OciError {
    #[error("invalid image reference `{input}`: {reason}")]
    #[diagnostic(
        code(kiti::oci::invalid_reference),
        help("references look like `[registry/]repository[:tag][@sha256:<hex>]`")
    )]
    InvalidReference { input: String, reason: &'static str },

    #[error("invalid platform `{input}`")]
    #[diagnostic(
        code(kiti::oci::invalid_platform),
        help("platforms look like `linux/amd64` or `linux/arm64/v8`")
    )]
    InvalidPlatform { input: String },

    #[error("invalid digest")]
    #[diagnostic(code(kiti::oci::invalid_digest))]
    Digest(#[source] kiti_artifact::ArtifactError),

    #[error("invalid extra CA bundle: {reason}")]
    #[diagnostic(
        code(kiti::oci::invalid_ca),
        help("the bundle must contain one or more PEM `CERTIFICATE` blocks")
    )]
    InvalidCaBundle { reason: String },

    #[error("cannot read registry auth file `{}`: {reason}", path.display())]
    #[diagnostic(
        code(kiti::oci::auth_file),
        help("fix or remove the file, or point `REGISTRY_AUTH_FILE` / `DOCKER_CONFIG` elsewhere")
    )]
    AuthFile {
        path: std::path::PathBuf,
        reason: String,
    },

    #[error("invalid proxy configuration: {reason}")]
    #[diagnostic(code(kiti::oci::proxy))]
    Proxy { reason: String },

    #[error("failed to build HTTP client")]
    #[diagnostic(code(kiti::oci::client))]
    Client(#[source] reqwest::Error),

    #[error("request to `{url}` failed")]
    #[diagnostic(
        code(kiti::oci::transport),
        help("check network connectivity, proxy settings and the registry's TLS certificate")
    )]
    Transport {
        url: String,
        #[source]
        source: reqwest::Error,
    },

    #[error("the registry took no more of the upload to `{url}` for {after:?}")]
    #[diagnostic(
        code(kiti::oci::upload_stalled),
        help("check the registry's load, disk space and network connection, then run it again")
    )]
    UploadStalled {
        url: String,
        after: std::time::Duration,
    },

    #[error("`{url}` returned HTTP {status}{}", detail.as_ref().map(|d| format!(": {d}")).unwrap_or_default())]
    #[diagnostic(code(kiti::oci::http_status))]
    HttpStatus {
        url: String,
        status: u16,
        /// Registry error codes and messages from the response body.
        detail: Option<String>,
    },

    #[error("`{url}` refused the credentials (HTTP {status})")]
    #[diagnostic(
        code(kiti::oci::unauthorized),
        help("check the registry credentials and that the account may access this repository")
    )]
    Unauthorized { url: String, status: u16 },

    #[error(
        "registry `{registry}` passed the request on to `{url}`, which wants a login of its own (HTTP 401)"
    )]
    #[diagnostic(
        code(kiti::oci::other_origin),
        help(
            "a registry's login is only sent to the scheme, host and port the kit names; if both are the same registry, use the name it answers with, or make its proxy pass on `Host` and `X-Forwarded-Proto`"
        )
    )]
    OtherOrigin { registry: String, url: String },

    #[error("registry `{registry}` is reached over HTTPS but wants the upload at `{url}`")]
    #[diagnostic(
        code(kiti::oci::insecure_upload),
        help(
            "nothing was uploaded there; make the proxy in front of the registry pass on `X-Forwarded-Proto: https`, or set the registry's external URL to `https://`"
        )
    )]
    InsecureUpload { registry: String, url: String },

    #[error("cannot obtain a token from `{realm}`: {reason}")]
    #[diagnostic(code(kiti::oci::token))]
    Token { realm: String, reason: String },

    #[error("not found: {what}")]
    #[diagnostic(code(kiti::oci::not_found))]
    NotFound { what: String },

    #[error("digest mismatch for {what}: expected {expected}, got {actual}")]
    #[diagnostic(
        code(kiti::oci::digest_mismatch),
        help("the content changed upstream or was tampered with; it was not used")
    )]
    DigestMismatch {
        what: String,
        expected: String,
        actual: String,
    },

    #[error("size mismatch for {what}: expected {expected} bytes, got {actual}")]
    #[diagnostic(code(kiti::oci::size_mismatch))]
    SizeMismatch {
        what: String,
        expected: u64,
        actual: u64,
    },

    #[error("{what} exceeds the size limit of {limit} bytes")]
    #[diagnostic(code(kiti::oci::too_large))]
    TooLarge { what: String, limit: u64 },

    #[error("invalid manifest {what}: {reason}")]
    #[diagnostic(code(kiti::oci::invalid_manifest))]
    InvalidManifest { what: String, reason: String },

    #[error("unsupported manifest media type `{media_type}` for {what}")]
    #[diagnostic(
        code(kiti::oci::unsupported_media_type),
        help("supported: OCI image index/manifest and Docker schema 2 manifest/list")
    )]
    UnsupportedMediaType { what: String, media_type: String },

    #[error("{what}: no manifest matches the requested platforms")]
    #[diagnostic(code(kiti::oci::no_platform))]
    NoMatchingPlatform { what: String },

    #[error("{what} has {found} layers of media type `{media_type}`; exactly one is needed")]
    #[diagnostic(code(kiti::oci::layer_not_found))]
    LayerNotFound {
        what: String,
        media_type: String,
        found: usize,
    },

    #[error("the registry protocol was violated by `{url}`: {reason}")]
    #[diagnostic(code(kiti::oci::protocol))]
    Protocol { url: String, reason: String },

    #[error("cannot push to `{target}`: {reason}")]
    #[diagnostic(code(kiti::oci::invalid_target))]
    InvalidTarget {
        target: String,
        reason: &'static str,
    },

    #[error("invalid image archive `{}`: {reason}", path.display())]
    #[diagnostic(
        code(kiti::oci::invalid_archive),
        help("pass `docker save` output, or an OCI image layout (directory or tarball)")
    )]
    InvalidArchive { path: PathBuf, reason: String },

    #[error("{what} has no usable file name ({name:?})")]
    #[diagnostic(
        code(kiti::oci::file_name),
        help("name the destination file with `--to PATH`")
    )]
    FileName { what: String, name: String },

    #[error("`{}` changed while it was pushed", path.display())]
    #[diagnostic(
        code(kiti::oci::file_changed),
        help("push it again once nothing writes to it, or push a copy")
    )]
    FileChanged { path: PathBuf },

    #[error("`{}` exists", path.display())]
    #[diagnostic(
        code(kiti::oci::file_exists),
        help("pass `--force` to replace a file, or another destination with `--to PATH`")
    )]
    FileExists { path: PathBuf },

    #[error("I/O error on `{}`", path.display())]
    #[diagnostic(code(kiti::oci::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

impl OciError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }

    /// Whether retrying the whole operation may succeed (network trouble,
    /// overload, an expired token mid-stream).
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Transport { .. } | Self::UploadStalled { .. } | Self::Protocol { .. } => true,
            Self::HttpStatus { status, .. } => matches!(status, 408 | 429 | 500..=599),
            Self::Unauthorized { status, .. } => *status == 401,
            _ => false,
        }
    }

    #[allow(clippy::needless_pass_by_value)] // takes errors and literals alike
    pub(crate) fn invalid_manifest(what: impl Into<String>, reason: impl ToString) -> Self {
        Self::InvalidManifest {
            what: what.into(),
            reason: reason.to_string(),
        }
    }
}

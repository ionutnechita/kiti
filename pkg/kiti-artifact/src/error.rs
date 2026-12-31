// SPDX-License-Identifier: Apache-2.0
//! Errors returned by this crate.
//!
//! URLs carried in errors are always redacted (see [`crate::redact_url`]);
//! transport errors are stripped of their URL before being stored.

use std::path::PathBuf;
use std::time::Duration;

use miette::Diagnostic;
use thiserror::Error;

/// Errors from digests, downloads, the cache and archive extraction.
#[derive(Debug, Error, Diagnostic)]
#[non_exhaustive]
pub enum ArtifactError {
    #[error("invalid digest `{input}`: {reason}")]
    #[diagnostic(
        code(kiti::artifact::invalid_digest),
        help("digests look like `sha256:<64 hex>` or `sha512:<128 hex>`")
    )]
    InvalidDigest { input: String, reason: &'static str },

    #[error("unsupported URL `{url}`: {reason}")]
    #[diagnostic(
        code(kiti::artifact::unsupported_url),
        help("use an https://, http:// or file:// URL")
    )]
    UnsupportedUrl { url: String, reason: &'static str },

    #[error("invalid extra CA bundle: {reason}")]
    #[diagnostic(
        code(kiti::artifact::invalid_ca),
        help("the bundle must contain one or more PEM `CERTIFICATE` blocks")
    )]
    InvalidCaBundle { reason: String },

    #[error("invalid proxy configuration: {reason}")]
    #[diagnostic(code(kiti::artifact::proxy))]
    Proxy { reason: String },

    #[error("failed to build HTTP client")]
    #[diagnostic(code(kiti::artifact::client))]
    Client(#[source] reqwest::Error),

    #[error("request to `{url}` failed")]
    #[diagnostic(
        code(kiti::artifact::transport),
        help("check network connectivity, proxy settings and the mirror's TLS certificate")
    )]
    Transport {
        url: String,
        #[source]
        source: reqwest::Error,
    },

    #[error("`{url}` returned HTTP {status}")]
    #[diagnostic(code(kiti::artifact::http_status))]
    HttpStatus { url: String, status: u16 },

    #[error("digest mismatch for `{url}`: expected {expected}, got {actual}")]
    #[diagnostic(
        code(kiti::artifact::digest_mismatch),
        help("the artifact changed upstream or was tampered with; it was not used")
    )]
    DigestMismatch {
        url: String,
        expected: String,
        actual: String,
    },

    #[error("`{url}` exceeds the size limit of {limit} bytes")]
    #[diagnostic(code(kiti::artifact::too_large))]
    TooLarge { url: String, limit: u64 },

    #[error("download of `{url}` did not finish within {after:?}")]
    #[diagnostic(code(kiti::artifact::deadline))]
    Deadline { url: String, after: Duration },

    #[error("I/O error on `{}`", path.display())]
    #[diagnostic(code(kiti::artifact::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("cannot read archive")]
    #[diagnostic(code(kiti::artifact::archive))]
    Archive(#[source] std::io::Error),

    #[error("refusing archive entry `{entry}`: {reason}")]
    #[diagnostic(
        code(kiti::artifact::unsafe_entry),
        help("the archive is malformed or malicious; it was not fully extracted")
    )]
    UnsafeEntry { entry: String, reason: &'static str },

    #[error("archive exceeds the {what} limit of {limit}")]
    #[diagnostic(
        code(kiti::artifact::archive_limit),
        help("the limit guards against decompression bombs; unpack a trusted archive with `tar`")
    )]
    ArchiveLimit { what: &'static str, limit: u64 },

    #[error("background task failed")]
    #[diagnostic(code(kiti::artifact::task))]
    Task(#[source] tokio::task::JoinError),
}

impl ArtifactError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}

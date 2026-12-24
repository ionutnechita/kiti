// SPDX-License-Identifier: Apache-2.0
//! Verified downloads and safe archive extraction.
//!
//! Every artifact kiti uses is pinned by a [`Digest`]. This crate provides:
//!
//! - [`Downloader`]: fetches `https://`, `http://` and `file://` URLs into a
//!   destination path, hashing while streaming and making the file visible
//!   only after its digest matched (temp file + atomic rename). Transient
//!   failures are retried with exponential backoff and jitter.
//! - [`Cache`]: a content-addressed store (`<cache>/<algorithm>/<hex>`)
//!   built on the downloader.
//! - [`extract_tar`] / [`extract_tar_reader`] / [`extract_tar_async`]:
//!   extraction of `.tar` and gzip-compressed tar archives that refuses
//!   path traversal, links (unless allowed and contained), device nodes and
//!   decompression bombs.
//!
//! URLs that appear in errors and logs are redacted with [`redact_url`]:
//! user info and query strings (which often carry tokens) are never shown.

mod cache;
mod digest;
mod download;
mod error;
mod extract;
mod proxy;

pub use cache::Cache;
pub use digest::{Algorithm, Digest, Hasher};
pub use download::{Downloader, DownloaderOptions, FetchOutcome, ProgressFn, redact_url};
pub use error::ArtifactError;
pub use extract::{ExtractOptions, extract_tar, extract_tar_async, extract_tar_reader};
pub use proxy::{ExplicitProxy, ProxyConfig, configure_proxy};

/// Result type used throughout this crate.
pub type Result<T, E = ArtifactError> = std::result::Result<T, E>;

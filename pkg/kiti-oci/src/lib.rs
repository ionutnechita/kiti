// SPDX-License-Identifier: Apache-2.0
//! OCI distribution client for kiti.
//!
//! Used to mirror container images and OCI artifacts (Helm charts) into the
//! local registry for offline installs:
//!
//! - [`Reference`]: image references with the usual normalisation
//!   (`nginx` → `docker.io/library/nginx:latest`), and [`Mirror`], which
//!   maps references onto the mirror registry
//!   (`registry.local:9000/docker.io/library/nginx:latest`).
//! - [`Client`]: the distribution API over reqwest + rustls with an extra
//!   CA, proxies from the environment (bypassed for the local registry),
//!   timeouts, retries with backoff on 408/429/5xx and transport errors, and
//!   anonymous, basic or bearer-token authentication (see [`Credentials`]).
//!   Manifests keep their raw bytes and digest; blobs are verified while
//!   they stream.
//! - [`Client::copy`]: copies an image, index or artifact with everything it
//!   references, concurrently and idempotently, preserving digests (see
//!   [`copy`] for how platform subsets are handled).
//! - [`Client::pull_artifact_layer`]: one verified layer to a file, e.g.
//!   a Helm chart `.tgz`.
//! - [`Client::push_file`] and [`Client::pull_file`]: any file as an artifact
//!   (see [`file`]).
//! - [`ImageArchive`] and [`Client::push_archive_image`]: images from
//!   `docker save` tarballs and OCI layouts, verified and pushed.
//! - [`load_auth_file`]: static logins from the user's container auth file.
//!
//! Credentials and tokens are never logged; URLs in logs and errors are
//! redacted with [`kiti_artifact::redact_url`].

mod archive;
mod auth;
mod auth_file;
mod client;
pub mod copy;
mod error;
pub mod file;
pub mod manifest;
mod pull;
mod reference;

pub use archive::{ArchiveImage, ImageArchive, ImportReport};
pub use auth::{Challenge, Credentials};
pub use auth_file::{auth_file_path, load_auth_file, parse_auth_file};
pub use client::{BlobStream, Client, ClientOptions, ManifestHead, PushOutcome, UploadMode};
pub use copy::{CopyOptions, CopyReport, Platforms};
pub use error::OciError;
pub use file::{PulledFile, PushedFile};
pub use kiti_artifact::Digest;
pub use kiti_artifact::{ExplicitProxy, ProxyConfig};
pub use manifest::{Descriptor, Manifest, ManifestKind, Platform};
pub use reference::{DEFAULT_TAG, DOCKER_HUB, DOCKER_HUB_API_HOST, Mirror, Reference};

/// Result type used throughout this crate.
pub type Result<T, E = OciError> = std::result::Result<T, E>;

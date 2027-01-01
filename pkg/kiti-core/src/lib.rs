// SPDX-License-Identifier: Apache-2.0
//! Core primitives shared by every kiti crate.
//!
//! This crate is deliberately small: it holds only types that have no better
//! home and that almost every other crate needs (workspace layout, secret
//! references). Domain errors live in the crate that owns the domain.

pub mod fs;
mod lock;
pub mod net;
pub mod paths;
pub mod redact;
pub mod secret;
pub mod tls;

pub use lock::{WorkspaceBusy, WorkspaceLock};
pub use paths::Workspace;
pub use secret::{SecretError, SecretRef};

/// Base URL for documentation links attached to diagnostics.
pub const DOCS_BASE: &str = "https://github.com/ionutnechita/kiti/blob/main/doc";

/// kiti version, as built.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

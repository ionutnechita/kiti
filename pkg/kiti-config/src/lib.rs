// SPDX-License-Identifier: Apache-2.0
//! Loading, layering and validation of kits.
//!
//! ```text
//! file ──render (minijinja)──▶ YAML ──header check──▶ imports first ──merge──▶ typed Kit ──▶ validate
//! ```
//!
//! See `doc/configuration.md` for the merge rules.

mod error;
mod loader;
mod merge;
mod validate;

pub use error::ConfigError;
pub use loader::{LoadedKit, Loader, MAX_IMPORT_DEPTH};
pub use merge::merge;
pub use validate::{Finding, Severity, validate};

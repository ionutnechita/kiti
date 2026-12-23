// SPDX-License-Identifier: Apache-2.0
//! Registries.
//!
//! Today: the local [zot](https://zotregistry.dev) registry kiti runs on the
//! Day-0 host — credentials, configuration, container spec and readiness
//! probe. Later: Harbor and external backends, image mirroring, OCI artifacts.

mod credentials;
mod error;
mod probe;
mod zot;

pub use credentials::{Credentials, htpasswd_line, load_or_generate_password};
pub use error::RegistryError;
pub use probe::{ProbeOptions, probe};
pub use zot::{ZOT_IMAGE, ZOT_PORT, ZotLayout, zot_config, zot_container};

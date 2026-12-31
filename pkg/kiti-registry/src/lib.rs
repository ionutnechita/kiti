// SPDX-License-Identifier: Apache-2.0
//! Registries.
//!
//! The local registries kiti runs on the Day-0 host — [zot](https://zotregistry.dev)
//! (one container) and [Harbor](https://goharbor.io) (a Docker Compose
//! project) — with their credentials, configuration and the readiness probe.
//! Later: image mirroring, OCI artifacts.

mod credentials;
mod error;
mod harbor;
mod harbor_api;
mod probe;
mod zot;

pub use credentials::{Credentials, htpasswd_line, load_or_generate_password};
pub use error::RegistryError;
pub use harbor::{
    HARBOR_ADMIN_USER, HARBOR_HTTPS_PORT, HARBOR_PREPARE_IMAGE, HARBOR_VERSION, Harbor,
    HarborContainer, HarborLayout, HarborSettings, TRIVY_DB, TRIVY_JAVA_DB, TrivyDb,
    check_harbor_password, harbor_compose_override, harbor_config, harbor_hostname,
};
pub use harbor_api::{ensure_harbor_projects, is_harbor_project_name};
pub use probe::{ProbeOptions, probe};
pub use zot::{ZOT_IMAGE, ZOT_PORT, ZotLayout, zot_config, zot_container};

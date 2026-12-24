// SPDX-License-Identifier: Apache-2.0
//! Native Helm chart loading and rendering.
//!
//! Charts load from a directory or a `.tgz` archive with [`Chart::load`]
//! and render with [`render`], producing the same documents, order and
//! `# Source:` headers as `helm template` (Helm 3.19):
//!
//! ```no_run
//! use kiti_helm::{Chart, ReleaseOptions, render};
//!
//! let chart = Chart::load("charts/podinfo")?;
//! let mut opts = ReleaseOptions::new("web", "apps");
//! opts.values = serde_json::json!({"replicaCount": 2});
//! let out = render(&chart, &opts)?;
//! for m in &out.manifests {
//!     println!("{} {}", m.source, m.kind);
//! }
//! # Ok::<(), kiti_helm::Error>(())
//! ```
//!
//! See the crate README for supported features and known gaps.

mod chart;
mod error;
mod ignore;
mod objects;
mod render;
mod schema;
mod toml;
mod values;
pub mod yaml;

pub use chart::{Chart, Dependency, File, MAX_CHART_SIZE, MAX_FILE_SIZE, Maintainer, Metadata};
pub use error::{Error, Result};
pub use render::{
    DEFAULT_API_VERSIONS, DEFAULT_KUBE_VERSION, Hook, INSTALL_ORDER, LookupFn, Manifest,
    ReleaseOptions, Rendered, render,
};

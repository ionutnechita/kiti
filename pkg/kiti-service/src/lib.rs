// SPDX-License-Identifier: Apache-2.0
//! Services: catalogs, selection and the build/deploy pipeline.
//!
//! A kit selects services by name from catalogs (the built-in one plus
//! those it lists). [`resolve`] turns the selection into an ordered plan:
//! catalog entry, namespace and merged values per service, dependencies
//! first.

mod catalog;
mod deploy;
mod error;
mod extensions;
mod fetch;
mod images;
mod mirror;
mod pipeline;
mod render;
mod resolve;

pub use catalog::{BUILTIN_CATALOG, Catalog, load_catalogs};
pub use deploy::{
    DeployOptions, DeployReport, deploy_service, inventory_for, is_installed, remove_service,
};
pub use error::ServiceError;
pub use fetch::{fetch_local, source};
pub use images::images_in;
pub use kiti_day0::{MirroredImage, mirror_images, oci_client};
pub use mirror::pull_chart;
pub use pipeline::{
    DeployAllReport, ServiceBuild, ServiceListing, build, deploy, kubeconfig_path, list, remove,
    selected,
};
pub use render::{HookStep, RenderedService, render_service};
pub use resolve::{ResolvedService, resolve};

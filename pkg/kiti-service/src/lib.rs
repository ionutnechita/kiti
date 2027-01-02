// SPDX-License-Identifier: Apache-2.0
//! Services: catalogs, selection and the build/deploy pipeline.
//!
//! A kit selects services by name from catalogs (the built-in one plus
//! those it lists). [`resolve`] turns the selection into an ordered plan:
//! catalog entry, namespace and merged values per service, dependencies
//! first.

mod access;
mod catalog;
mod check;
mod deploy;
mod error;
mod executor;
mod extensions;
mod fetch;
mod files;
mod images;
mod mirror;
mod patch;
mod pin;
mod pipeline;
mod render;
mod resolve;
mod revision;
mod tls;
mod values;

pub use access::{ClusterAccess, ExistingRecord};
pub use catalog::{BUILTIN_CATALOG, Catalog, load_catalogs};
pub use check::check_services;
pub use deploy::{
    Changes, DeployOptions, DeployReport, KeptObject, Removal, Unchecked, deploy_service,
    inventory_for, is_installed, remove_service,
};
pub use error::ServiceError;
pub use executor::{executor_context, image_pusher};
pub use fetch::{fetch_local, source};
pub use files::{file_pusher, staging};
pub use images::images_in;
pub use kiti_day0::{MirroredImage, mirror_images, oci_client};
pub use mirror::pull_chart;
pub use pin::{PinnedChart, pin_chart};
pub use pipeline::{
    DeployAllReport, ServiceBuild, ServiceListing, SetRemoval, build, deploy, list, remove,
    selected,
};
pub use render::{HookStep, RenderOptions, RenderedService, render_service};
pub use resolve::{ResolvedService, resolve, resolve_for, resolve_in};
pub use tls::{ISSUER_BUNDLE, ISSUER_SET, certificate_objects, check_pki, issuer_objects};
pub use values::{BUILD_PLACEHOLDER, has_secrets, with_placeholders, with_secrets};

// SPDX-License-Identifier: Apache-2.0
//! Kubernetes client layer for kiti.
//!
//! - [`KubeClient`] is built from an explicit kubeconfig file or YAML (plus an
//!   optional context) and caches API discovery, refreshing it on unknown kinds.
//! - [`parse_manifests`] turns multi-document YAML or JSON into dynamic objects.
//! - [`KubeClient::apply`] server-side applies a batch with field manager
//!   `kiti`. Order: Namespaces, CRDs, other cluster-scoped kinds, namespaced
//!   kinds. CRDs of the batch are waited for before their custom resources.
//! - [`KubeClient::apply_set`] / [`KubeClient::delete_set`] manage a labelled
//!   set of objects recorded in a `ConfigMap`, with prune.
//! - [`KubeClient::wait_ready`] and friends poll with a timeout and
//!   cancellation; a timeout lists every object that is not ready and why.
//!
//! ```no_run
//! use std::path::Path;
//! use kiti_kube::{ApplySetOptions, Inventory, KubeClient, WaitOptions, parse_manifests};
//!
//! # async fn run() -> Result<(), kiti_kube::KubeError> {
//! let kube = KubeClient::from_kubeconfig_file(Path::new("/work/kubeconfig"), None).await?;
//! let objects = parse_manifests("apiVersion: v1\nkind: Namespace\nmetadata: {name: demo}\n", "inline")?;
//! let inv = Inventory::new("demo")?;
//! let opts = ApplySetOptions { prune: true, ..ApplySetOptions::default() };
//! let report = kube.apply_set(&inv, objects, &opts).await?;
//! let refs: Vec<_> = report.applied.iter().map(|a| a.object.clone()).collect();
//! kube.wait_ready(&refs, &WaitOptions::default()).await?;
//! # Ok(())
//! # }
//! ```
//!
//! The crate enables the `k8s-openapi` feature `v1_34`; binaries must not
//! select a different Kubernetes version feature.

mod apply;
mod client;
mod error;
mod inventory;
mod manifest;
mod namespace;
mod pods;
mod status;
mod wait;

pub use apply::{ApplyAction, ApplyOptions, ApplyResult, FIELD_MANAGER, Planned};
pub use client::{KubeClient, ResolvedKind};
pub use error::{KubeError, NotReady};
pub use inventory::{
    ApplySetOptions, ApplySetReport, DEFAULT_INVENTORY_NAMESPACE, DeleteAction, DeleteOptions,
    DeleteResult, Expected, Inventory, InventoryRecord, Propagation, RESOURCE_POLICY, Revision,
    SYSTEM_NAMESPACES,
};
pub use manifest::{
    INVENTORY_LABEL, MANAGED_BY_LABEL, MANAGED_BY_VALUE, ObjectRef, Tier, parse_manifests,
    set_labels, sort_for_apply, validate_inventory_name,
};
pub use namespace::NamespaceOwner;
pub use pods::ContainerLogs;
pub use status::{Readiness, WaitFor, completion, readiness};
pub use wait::WaitOptions;

pub use kube::api::DynamicObject;
pub use tokio_util::sync::CancellationToken;

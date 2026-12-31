// SPDX-License-Identifier: Apache-2.0
//! KIND (Kubernetes in containers) provider.
//!
//! kiti drives a pinned, digest-verified `kind` binary and pinned node
//! images. Every node's containerd pulls through the Day-0 registry: the
//! registry itself is trusted with the kiti CA, and common upstream
//! registries (`docker.io`, `registry.k8s.io`, …) are mirrored to
//! `<registry>/<upstream-host>/<repository>`, falling back to the upstream
//! when an image is not mirrored. With every image mirrored the cluster
//! builds without internet access.

mod cluster;
mod config;
mod error;
mod tool;

pub use cluster::{BuildOutcome, BuildReport, Kind};
pub use config::{INGRESS_READY_LABEL, kind_config};
pub use error::KindError;
pub use tool::{
    KIND_VERSION, LOAD_BALANCER_IMAGE, LOAD_BALANCER_TAG, NODE_IMAGES, host_images,
    kubernetes_version, node_image,
};

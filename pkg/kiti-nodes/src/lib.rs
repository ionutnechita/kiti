// SPDX-License-Identifier: Apache-2.0
//! Reaching and preparing a kit's nodes for kiti's SSH-driven cluster
//! providers.
//!
//! - [`connect`]: every node of the kit as a connected executor target;
//! - [`Remote`]: idempotent operations on one node (files, uploads,
//!   systemd units), always as argv, never as concatenated shell strings;
//! - [`ClusterReport`]: what a provider did, per node;
//! - [`kubeconfig`]: storing a cluster's admin kubeconfig in the workspace;
//! - [`system`]: time synchronisation and swap on the nodes.

mod connect;
mod error;
pub mod kubeconfig;
mod remote;
mod report;
pub mod system;

pub use connect::{
    ClusterNode, InventoryError, UnknownHosts, connect, connect_nodes, host_key_pin, ssh_config,
};
pub use error::NodesError;
pub use remote::{Arch, Remote};
pub use report::{
    ClusterOutcome, ClusterReport, JoinFile, JoinInstructions, NodeAction, NodeReport,
};

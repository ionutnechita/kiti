// SPDX-License-Identifier: Apache-2.0
//! Reaching and preparing a kit's nodes for kiti's SSH-driven cluster
//! providers.
//!
//! - [`connect`]: every node of the kit as a connected executor target;
//! - [`Remote`]: idempotent operations on one node (files, uploads,
//!   systemd units), always as argv, never as concatenated shell strings;
//! - [`PendingRestart`]: changes that need a service restart, remembered
//!   on the node until it happened;
//! - [`ClusterReport`]: what a provider did, per node;
//! - [`snapshot`]: etcd snapshots on the Day-0 host;
//! - [`kubeconfig`]: storing a cluster's admin kubeconfig in the workspace;
//! - [`system`]: time synchronisation and swap on the nodes.

mod connect;
mod error;
pub mod kubeconfig;
mod pending;
mod remote;
mod report;
pub mod snapshot;
pub mod system;

pub use connect::{
    ClusterNode, InventoryError, UnknownHosts, connect, connect_nodes, connect_only, host_key_pin,
    ssh_config, try_connect_nodes,
};
pub use error::NodesError;
pub use pending::PendingRestart;
pub use remote::{Arch, Remote};
pub use report::{
    ClusterOutcome, ClusterReport, JoinFile, JoinInstructions, NodeAction, NodeReport,
};
pub use snapshot::{RestoreReport, SnapshotError, SnapshotFile, SnapshotInfo, SnapshotReport};

// SPDX-License-Identifier: Apache-2.0
use std::path::PathBuf;

use kiti_api::v1alpha1::Role;
use serde::Serialize;

/// What `cluster build`, `join` or `remove` did.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClusterReport {
    pub cluster: String,
    pub provider: String,
    pub outcome: ClusterOutcome,
    /// Kubernetes or distribution version installed.
    pub version: String,
    /// Admin kubeconfig in the workspace (absent after removal).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kubeconfig: Option<PathBuf>,
    pub nodes: Vec<NodeReport>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ClusterOutcome {
    Created,
    Changed,
    Unchanged,
    Removed,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeReport {
    pub name: String,
    pub roles: Vec<Role>,
    pub action: NodeAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NodeAction {
    /// First control-plane node, cluster created on it.
    Initialized,
    /// Joined the existing cluster.
    Joined,
    /// Already part of the cluster, configuration unchanged.
    Unchanged,
    /// Configuration rewritten and service restarted.
    Reconfigured,
    /// Drained, deleted from the cluster and cleaned up.
    Removed,
    /// Not touched by this operation.
    Skipped,
}

impl ClusterReport {
    /// One line per node, for humans.
    pub fn summary(&self) -> String {
        use std::fmt::Write as _;
        let mut s = format!(
            "cluster `{}` ({} {}): {:?}\n",
            self.cluster, self.provider, self.version, self.outcome
        );
        for n in &self.nodes {
            let _ = writeln!(s, "  {:<20} {:?}", n.name, n.action);
        }
        s
    }
}

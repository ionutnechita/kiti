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

/// What a node kiti does not install needs to join the cluster
/// (`kiti cluster join-command`): files to write, then commands to run as
/// root. Holds the join token and the registry login: shown to the user,
/// never logged or stored.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinInstructions {
    pub provider: String,
    /// Kubernetes or distribution version the node must run.
    pub version: String,
    pub files: Vec<JoinFile>,
    /// argv of each command, in order.
    pub commands: Vec<Vec<String>>,
    /// When the join token stops working (RFC 3339); `None`: it does not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires: Option<String>,
    /// Whether the node joins as a control plane (etcd member).
    pub control_plane: bool,
    /// Things to know before running it (an even etcd member count, …).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl JoinInstructions {
    /// The instructions as a POSIX `sh` script to run as root on the node
    /// (every value quoted).
    pub fn script(&self) -> String {
        use std::fmt::Write as _;

        use kiti_exec::{shell_join, shell_quote};
        let mut s = format!(
            "#!/bin/sh\n# Joins this node to the {} cluster ({}){}; run as root.\n",
            self.provider,
            self.version,
            if self.control_plane {
                " as a control-plane node"
            } else {
                ""
            }
        );
        if let Some(e) = &self.expires {
            let _ = writeln!(s, "# The join token expires at {e}.");
        }
        for w in &self.warnings {
            let _ = writeln!(s, "# Warning: {}", w.replace('\n', " "));
        }
        s.push_str("set -eu\numask 077\n");
        for f in &self.files {
            let dir = std::path::Path::new(&f.path)
                .parent()
                .map_or_else(|| "/".to_owned(), |d| d.to_string_lossy().into_owned());
            s.push_str(&shell_join(&["mkdir", "-p", &dir]));
            s.push('\n');
            let _ = writeln!(
                s,
                "printf '%s' {} > {}",
                shell_quote(&f.content),
                shell_quote(&f.path)
            );
            s.push_str(&shell_join(&["chmod", &f.mode, &f.path]));
            s.push('\n');
        }
        for c in &self.commands {
            s.push_str(&shell_join(c));
            s.push('\n');
        }
        s
    }
}

impl std::fmt::Debug for JoinInstructions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JoinInstructions(<redacted>)")
    }
}

/// A file of [`JoinInstructions`].
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinFile {
    pub path: String,
    /// Octal mode (`0600`).
    pub mode: String,
    pub content: String,
}

impl std::fmt::Debug for JoinFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "JoinFile({}, <redacted>)", self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_script_quotes_everything() {
        let j = JoinInstructions {
            provider: "rke2".into(),
            version: "v1".into(),
            files: vec![JoinFile {
                path: "/etc/x/config.yaml".into(),
                mode: "0600".into(),
                content: "token: 'a b'\n$(reboot)\n".into(),
            }],
            commands: vec![vec![
                "systemctl".into(),
                "enable".into(),
                "--now".into(),
                "x y".into(),
            ]],
            expires: None,
            control_plane: false,
            warnings: vec!["two\nlines".into()],
        };
        let s = j.script();
        assert!(s.starts_with("#!/bin/sh\n# Joins this node to the rke2 cluster (v1); run as root.\n# Warning: two lines\nset -eu\numask 077\n"), "{s}");
        assert!(s.contains("mkdir -p /etc/x\n"));
        assert!(
            s.contains("printf '%s' 'token: '\\''a b'\\''\n$(reboot)\n' > /etc/x/config.yaml\n"),
            "{s}"
        );
        assert!(s.contains("chmod 0600 /etc/x/config.yaml\n"));
        assert!(s.ends_with("systemctl enable --now 'x y'\n"));
    }
}

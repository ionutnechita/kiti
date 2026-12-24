// SPDX-License-Identifier: Apache-2.0
//! Turning a kit's nodes into connected executor targets.

use std::path::Path;
use std::sync::Arc;

use kiti_api::v1alpha1::Node;
use kiti_config::LoadedKit;
use kiti_core::SecretError;
use kiti_exec::{ExecError, Local, Transport};
use kiti_executor::{Inventory, Target};
use kiti_ssh::{Auth, HostKeyPolicy, SshConfig, SshTransport};

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum InventoryError {
    #[error("node `{0}` has no `ssh` settings")]
    #[diagnostic(code(kiti::inventory::no_ssh))]
    NoSsh(String),
    #[error("node `{node}`: credentials")]
    #[diagnostic(code(kiti::inventory::secret))]
    Secret {
        node: String,
        #[source]
        #[diagnostic_source]
        source: SecretError,
    },
    #[error("cannot locate ~/.ssh/known_hosts: HOME is not set")]
    #[diagnostic(code(kiti::inventory::known_hosts))]
    NoKnownHosts,
    #[error(transparent)]
    #[diagnostic(transparent)]
    Connect(#[from] ExecError),
}

/// How unknown host keys are treated for nodes without a pinned `hostKey`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnknownHosts {
    /// Reject hosts missing from `known_hosts`.
    #[default]
    Reject,
    /// Record new hosts in `known_hosts` (changed keys are still rejected).
    AcceptNew,
}

/// SSH settings for `node`.
pub fn ssh_config(
    node: &Node,
    base: &Path,
    unknown: UnknownHosts,
) -> Result<SshConfig, InventoryError> {
    let ssh = node
        .ssh
        .as_ref()
        .ok_or_else(|| InventoryError::NoSsh(node.name.clone()))?;
    let secret = |source| InventoryError::Secret {
        node: node.name.clone(),
        source,
    };
    let auth = match (&ssh.key, &ssh.password) {
        (Some(k), _) => Auth::Key {
            private_key: k.resolve(base).map_err(secret)?,
            passphrase: None,
        },
        (None, Some(p)) => Auth::Password(p.resolve(base).map_err(secret)?),
        (None, None) => Auth::Agent,
    };
    let provisioned = provisioned_host_key(base, &node.name);
    let policy = match (ssh.host_key.as_ref().or(provisioned.as_ref()), unknown) {
        (Some(pin), _) => HostKeyPolicy::Pinned(pin.clone()),
        (None, u) => {
            let path = kiti_ssh::default_known_hosts_path().ok_or(InventoryError::NoKnownHosts)?;
            match u {
                UnknownHosts::AcceptNew => HostKeyPolicy::AcceptNew { path },
                UnknownHosts::Reject => HostKeyPolicy::KnownHosts { path },
            }
        }
    };
    Ok(SshConfig::new(
        node.name.clone(),
        node.address.to_string(),
        ssh.user.clone(),
        auth,
        policy,
    )
    .port(ssh.port))
}

/// Host public key kiti generated for `node` when it installed its OS
/// (`<workspace>/.kiti/os/<node>/ssh_host_ed25519_key.pub`); such nodes
/// are trusted with exactly that key.
fn provisioned_host_key(base: &Path, node: &str) -> Option<String> {
    let path = kiti_core::Workspace::new(base)
        .state_dir()
        .join("os")
        .join(node)
        .join("ssh_host_ed25519_key.pub");
    let line = std::fs::read_to_string(path).ok()?;
    let mut parts = line.split_whitespace();
    Some(format!("{} {}", parts.next()?, parts.next()?))
}

/// The Day-0 host plus every node of the kit, connected in parallel.
///
/// With `placeholders`, nodes get local stand-in transports and nothing is
/// connected (for dry runs, where nothing executes).
pub async fn connect(
    loaded: &LoadedKit,
    unknown: UnknownHosts,
    placeholders: bool,
) -> Result<Inventory, InventoryError> {
    let nodes = &loaded.kit.spec.nodes;
    let mut inventory = Inventory {
        day0: Some(Target::day0(Arc::new(Local::default()))),
        nodes: Vec::new(),
    };
    if placeholders {
        inventory.nodes = nodes
            .iter()
            .map(|n| Target::node(n.clone(), Arc::new(Local::new(n.name.clone()))))
            .collect();
        return Ok(inventory);
    }
    let mut set = tokio::task::JoinSet::new();
    for (i, n) in nodes.iter().enumerate() {
        let cfg = ssh_config(n, &loaded.base_dir, unknown)?;
        set.spawn(async move { (i, SshTransport::connect(cfg).await) });
    }
    let mut connected: Vec<(usize, Arc<dyn Transport>)> = Vec::with_capacity(nodes.len());
    while let Some(joined) = set.join_next().await {
        let (i, t) = match joined {
            Ok(r) => r,
            Err(e) => std::panic::resume_unwind(e.into_panic()),
        };
        connected.push((i, Arc::new(t?)));
    }
    connected.sort_by_key(|(i, _)| *i);
    inventory.nodes = connected
        .into_iter()
        .map(|(i, t)| Target::node(nodes[i].clone(), t))
        .collect();
    Ok(inventory)
}

/// A node of the kit with a connection to it.
#[derive(Clone, Debug)]
pub struct ClusterNode {
    pub node: Node,
    pub remote: crate::Remote,
}

/// Every node of the kit, connected in parallel, in kit order.
pub async fn connect_nodes(
    loaded: &LoadedKit,
    unknown: UnknownHosts,
) -> Result<Vec<ClusterNode>, InventoryError> {
    let inventory = connect(loaded, unknown, false).await?;
    Ok(inventory
        .nodes
        .into_iter()
        .map(|t| {
            let node = t.node.expect("inventory nodes carry a Node");
            ClusterNode {
                remote: crate::Remote::new(node.name.clone(), t.transport),
                node,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provisioned_nodes_are_pinned_to_their_generated_key() {
        let d = tempfile::tempdir().unwrap();
        let node: Node = serde_json::from_value(serde_json::json!({
            "name": "bm-1", "address": "10.0.0.11", "roles": ["worker"],
            "ssh": { "user": "kiti", "password": { "value": "x" } }
        }))
        .unwrap();
        let dir = d.path().join(".kiti/os/bm-1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("ssh_host_ed25519_key.pub"),
            "ssh-ed25519 AAAAC3Nza bm-1\n",
        )
        .unwrap();
        let cfg = ssh_config(&node, d.path(), UnknownHosts::AcceptNew).unwrap();
        assert_eq!(
            cfg.host_key_policy,
            HostKeyPolicy::Pinned("ssh-ed25519 AAAAC3Nza".into())
        );
        assert_eq!(provisioned_host_key(d.path(), "other"), None);
    }
}

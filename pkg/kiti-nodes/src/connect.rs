// SPDX-License-Identifier: Apache-2.0
//! Turning a kit's nodes into connected executor targets.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kiti_api::v1alpha1::{Node, SshJump};
use kiti_config::LoadedKit;
use kiti_core::{SecretError, SecretRef};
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
    #[error("node `{node}`: jump host node `{jump}` is not in the kit or has no `ssh` settings")]
    #[diagnostic(code(kiti::inventory::jump))]
    Jump { node: String, jump: String },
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

/// SSH settings for `node`; `nodes` (the kit's) resolve a jump host given
/// by node name. A jump host is never trusted on first use, whatever
/// `unknown` says.
pub fn ssh_config(
    node: &Node,
    nodes: &[Node],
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
    let auth = auth(ssh.key.as_ref(), ssh.password.as_ref(), base).map_err(secret)?;
    let provisioned = provisioned_host_key(base, &node.name);
    let policy = policy(ssh.host_key.as_ref().or(provisioned.as_ref()), unknown)?;
    let mut cfg = SshConfig::new(
        node.name.clone(),
        node.address.to_string(),
        ssh.user.clone(),
        auth,
        policy,
    )
    .port(ssh.port);
    if let Some(j) = &ssh.jump {
        cfg = cfg.jump(jump_config(node, j, nodes, base)?);
    }
    Ok(cfg)
}

fn jump_config(
    node: &Node,
    j: &SshJump,
    nodes: &[Node],
    base: &Path,
) -> Result<SshConfig, InventoryError> {
    if let Some(name) = &j.node {
        let err = || InventoryError::Jump {
            node: node.name.clone(),
            jump: name.clone(),
        };
        let other = nodes.iter().find(|n| &n.name == name).ok_or_else(err)?;
        if other.ssh.as_ref().is_none_or(|s| s.jump.is_some()) {
            return Err(err());
        }
        return ssh_config(other, nodes, base, UnknownHosts::Reject);
    }
    let label = format!("{} (jump)", node.name);
    let host = j.address.clone().ok_or_else(|| InventoryError::Jump {
        node: node.name.clone(),
        jump: "<no address>".into(),
    })?;
    let auth = auth(j.key.as_ref(), j.password.as_ref(), base).map_err(|source| {
        InventoryError::Secret {
            node: label.clone(),
            source,
        }
    })?;
    let user = j.user.clone().unwrap_or_else(|| {
        node.ssh
            .as_ref()
            .map(|s| s.user.clone())
            .unwrap_or_default()
    });
    Ok(SshConfig::new(
        label,
        host,
        user,
        auth,
        policy(j.host_key.as_ref(), UnknownHosts::Reject)?,
    )
    .port(j.port))
}

fn auth(
    key: Option<&SecretRef>,
    password: Option<&SecretRef>,
    base: &Path,
) -> Result<Auth, SecretError> {
    Ok(match (key, password) {
        (Some(k), _) => Auth::Key {
            private_key: k.resolve(base)?,
            passphrase: None,
        },
        (None, Some(p)) => Auth::Password(p.resolve(base)?),
        (None, None) => Auth::Agent,
    })
}

fn policy(pin: Option<&String>, unknown: UnknownHosts) -> Result<HostKeyPolicy, InventoryError> {
    Ok(match (pin, unknown) {
        (Some(pin), _) => HostKeyPolicy::Pinned(pin.clone()),
        (None, u) => {
            let path = kiti_ssh::default_known_hosts_path().ok_or(InventoryError::NoKnownHosts)?;
            match u {
                UnknownHosts::AcceptNew => HostKeyPolicy::AcceptNew { path },
                UnknownHosts::Reject => HostKeyPolicy::KnownHosts { path },
            }
        }
    })
}

/// Where kiti pins the host public key of `node`:
/// `<workspace>/.kiti/os/<node>/ssh_host_ed25519_key.pub`. Written when
/// kiti generates the key (OS installs) or reads it over a verified channel
/// (Cluster API nodes); such nodes are trusted with exactly that key.
pub fn host_key_pin(base: &Path, node: &str) -> PathBuf {
    kiti_core::Workspace::new(base)
        .state_dir()
        .join("os")
        .join(node)
        .join("ssh_host_ed25519_key.pub")
}

/// The key pinned at [`host_key_pin`], as `ssh-<type> AAAA…`.
fn provisioned_host_key(base: &Path, node: &str) -> Option<String> {
    let line = std::fs::read_to_string(host_key_pin(base, node)).ok()?;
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
    if placeholders {
        return Ok(Inventory {
            nodes: loaded
                .kit
                .spec
                .nodes
                .iter()
                .map(|n| Target::node(n.clone(), Arc::new(Local::new(n.name.clone()))))
                .collect(),
            ..day0_only()
        });
    }
    connect_where(loaded, unknown, |_| true).await
}

/// Like [`connect`], but only the nodes named in `names` are connected; the
/// others are listed as left out.
pub async fn connect_only(
    loaded: &LoadedKit,
    unknown: UnknownHosts,
    names: &BTreeSet<String>,
) -> Result<Inventory, InventoryError> {
    connect_where(loaded, unknown, |n| names.contains(&n.name)).await
}

fn day0_only() -> Inventory {
    Inventory {
        day0: Some(Target::day0(Arc::new(Local::default()))),
        ..Inventory::default()
    }
}

async fn connect_where(
    loaded: &LoadedKit,
    unknown: UnknownHosts,
    wanted: impl Fn(&Node) -> bool,
) -> Result<Inventory, InventoryError> {
    let nodes = &loaded.kit.spec.nodes;
    let mut inventory = day0_only();
    let mut set = tokio::task::JoinSet::new();
    for (i, n) in nodes.iter().enumerate() {
        if !wanted(n) {
            inventory.left_out.insert(n.name.clone());
            continue;
        }
        let cfg = ssh_config(n, nodes, &loaded.base_dir, unknown)?;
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

/// The nodes `pick` selects, connected in parallel, in kit order. One that
/// cannot be reached does not hide the others.
pub async fn try_connect_nodes(
    loaded: &LoadedKit,
    unknown: UnknownHosts,
    pick: impl Fn(&Node) -> bool,
) -> Vec<Result<ClusterNode, InventoryError>> {
    let nodes = &loaded.kit.spec.nodes;
    let mut set = tokio::task::JoinSet::new();
    let mut done = Vec::new();
    for (i, n) in nodes.iter().enumerate().filter(|(_, n)| pick(n)) {
        match ssh_config(n, nodes, &loaded.base_dir, unknown) {
            Ok(cfg) => {
                set.spawn(async move { (i, SshTransport::connect(cfg).await) });
            }
            Err(e) => done.push((i, Err(e))),
        }
    }
    while let Some(joined) = set.join_next().await {
        let (i, t) = match joined {
            Ok(r) => r,
            Err(e) => std::panic::resume_unwind(e.into_panic()),
        };
        let node = nodes[i].clone();
        let connected = t.map(|t| ClusterNode {
            remote: crate::Remote::new(node.name.clone(), Arc::new(t)),
            node,
        });
        done.push((i, connected.map_err(InventoryError::from)));
    }
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, r)| r).collect()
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
        let cfg = ssh_config(&node, &[], d.path(), UnknownHosts::AcceptNew).unwrap();
        assert_eq!(
            cfg.host_key_policy,
            HostKeyPolicy::Pinned("ssh-ed25519 AAAAC3Nza".into())
        );
        assert_eq!(provisioned_host_key(d.path(), "other"), None);
    }

    fn node(v: serde_json::Value) -> Node {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn jump_hosts_are_resolved_and_never_trusted_on_first_use() {
        let d = tempfile::tempdir().unwrap();
        let bastion = node(serde_json::json!({
            "name": "edge-1", "address": "10.0.0.11", "roles": ["control-plane"],
            "ssh": { "user": "ops", "port": 2222, "hostKey": "ssh-ed25519 AAAAbastion" }
        }));
        let inner = node(serde_json::json!({
            "name": "edge-2", "address": "192.168.5.12", "roles": ["worker"],
            "ssh": { "user": "kiti", "jump": { "node": "edge-1" } }
        }));
        let nodes = [bastion.clone(), inner.clone()];
        let cfg = ssh_config(&inner, &nodes, d.path(), UnknownHosts::AcceptNew).unwrap();
        assert!(matches!(
            cfg.host_key_policy,
            HostKeyPolicy::AcceptNew { .. }
        ));
        let j = cfg.jump.as_deref().unwrap();
        assert_eq!(
            (j.host.as_str(), j.port, j.user.as_str()),
            ("10.0.0.11", 2222, "ops")
        );
        assert_eq!(
            j.host_key_policy,
            HostKeyPolicy::Pinned("ssh-ed25519 AAAAbastion".into())
        );

        let explicit = node(serde_json::json!({
            "name": "edge-3", "address": "192.168.5.13", "roles": ["worker"],
            "ssh": { "user": "kiti", "jump": { "address": "bastion.example", "user": "jump" } }
        }));
        let cfg = ssh_config(&explicit, &nodes, d.path(), UnknownHosts::AcceptNew).unwrap();
        let j = cfg.jump.as_deref().unwrap();
        assert_eq!(
            (j.host.as_str(), j.port, j.user.as_str()),
            ("bastion.example", 22, "jump")
        );
        assert!(matches!(
            j.host_key_policy,
            HostKeyPolicy::KnownHosts { .. }
        ));

        let missing = node(serde_json::json!({
            "name": "edge-4", "address": "192.168.5.14", "roles": ["worker"],
            "ssh": { "user": "kiti", "jump": { "node": "nope" } }
        }));
        assert!(matches!(
            ssh_config(&missing, &nodes, d.path(), UnknownHosts::Reject),
            Err(InventoryError::Jump { .. })
        ));
        // A jump host that needs a jump host itself.
        let chained = node(serde_json::json!({
            "name": "edge-5", "address": "192.168.5.15", "roles": ["worker"],
            "ssh": { "user": "kiti", "jump": { "node": "edge-2" } }
        }));
        assert!(matches!(
            ssh_config(&chained, &nodes, d.path(), UnknownHosts::Reject),
            Err(InventoryError::Jump { .. })
        ));
    }
}

// SPDX-License-Identifier: Apache-2.0
//! The cluster's etcd members, as a control plane that stays in the
//! cluster sees them: `etcdctl` in its etcd container. Files on a node say
//! nothing about membership (a learner has them all, a dead member's node
//! may have left the kit), so removals are decided on this.

use std::collections::BTreeSet;
use std::net::IpAddr;
use std::time::Duration;

use kiti_exec::{Cmd, Output};
use kiti_nodes::{ClusterNode, NodesError, Remote};
use serde::Deserialize;

use crate::render::CRI_SOCKET;
use crate::{KubeadmError, PATH};

const LOCAL: &str = "https://127.0.0.1:2379";
const TIMEOUT: Duration = Duration::from_mins(1);
/// For what reads or writes the whole database.
const SNAPSHOT_TIMEOUT: Duration = Duration::from_mins(10);

/// One entry of `etcdctl member list -w json`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Member {
    #[serde(rename = "ID")]
    pub(crate) id: u64,
    /// Empty until the member started.
    #[serde(default)]
    pub(crate) name: String,
    #[serde(rename = "peerURLs", default)]
    peer_urls: Vec<String>,
    /// Absent until the member started.
    #[serde(rename = "clientURLs", default)]
    client_urls: Vec<String>,
    /// Copies the data without a vote; left out when false.
    #[serde(rename = "isLearner", default)]
    learner: bool,
}

#[derive(Deserialize)]
struct MemberList {
    members: Vec<Member>,
}

/// One entry of `etcdctl endpoint health -w json`.
#[derive(Deserialize)]
struct Health {
    endpoint: String,
    health: bool,
}

/// The members and which voters answer.
#[derive(Clone, Debug, Default)]
pub(crate) struct View {
    pub(crate) members: Vec<Member>,
    pub(crate) healthy: BTreeSet<u64>,
}

/// Why members must not be removed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// No healthy voter would be left.
    Last,
    /// More than half of the voters at once.
    TooMany { removing: usize, total: usize },
    /// Without `member`, the healthy voters are no majority.
    Quorum {
        member: String,
        healthy: usize,
        voters: usize,
        sick: Vec<String>,
    },
}

impl Member {
    fn label(&self) -> String {
        if self.name.is_empty() {
            format!("{:x} (never started)", self.id)
        } else {
            self.name.clone()
        }
    }

    fn at(&self, address: IpAddr) -> bool {
        self.peer_urls.iter().any(|u| {
            u.parse::<url::Url>().is_ok_and(|u| match u.host() {
                Some(url::Host::Ipv4(a)) => IpAddr::V4(a) == address,
                Some(url::Host::Ipv6(a)) => IpAddr::V6(a) == address,
                _ => false,
            })
        })
    }
}

impl View {
    /// The member with one of `names`, or at `address`. An error when these
    /// are different members.
    pub(crate) fn find(&self, names: &[&str], address: IpAddr) -> Result<Option<u64>, String> {
        let mut found = self
            .members
            .iter()
            .filter(|m| names.contains(&m.name.as_str()) || m.at(address));
        match (found.next(), found.next()) {
            (Some(_), Some(_)) => Err(format!(
                "several etcd members match {} ({address})",
                names.join(", ")
            )),
            (m, _) => Ok(m.map(|m| m.id)),
        }
    }

    /// Whether the members `removing` may go one after the other, in this
    /// order: every time, the healthy voters left must be a majority of the
    /// voters left. Learners have no vote.
    pub(crate) fn check_removal(&self, removing: &[u64]) -> Result<(), Refusal> {
        let mut left: Vec<&Member> = self.members.iter().filter(|m| !m.learner).collect();
        let total = left.len();
        let mut refusal = None;
        let mut gone = 0;
        for id in removing {
            let Some(i) = left.iter().position(|m| m.id == *id) else {
                continue;
            };
            let member = left.remove(i);
            gone += 1;
            let (well, sick): (Vec<&Member>, Vec<&Member>) =
                left.iter().partition(|m| self.healthy.contains(&m.id));
            if well.is_empty() {
                return Err(Refusal::Last);
            }
            if refusal.is_none() && well.len() * 2 <= left.len() {
                refusal = Some(Refusal::Quorum {
                    member: member.label(),
                    healthy: well.len(),
                    voters: left.len(),
                    sick: sick.iter().map(|m| m.label()).collect(),
                });
            }
        }
        if gone * 2 > total {
            return Err(Refusal::TooMany {
                removing: gone,
                total,
            });
        }
        refusal.map_or(Ok(()), Err)
    }
}

fn unclear(node: &str, reason: impl Into<String>) -> KubeadmError {
    KubeadmError::EtcdUnclear {
        node: node.to_owned(),
        reason: reason.into(),
    }
}

/// `crictl <args>` on the node.
pub(crate) fn crictl(args: &[&str]) -> Cmd {
    let mut argv = vec!["env", PATH, "crictl", "--runtime-endpoint", CRI_SOCKET];
    argv.extend_from_slice(args);
    Cmd::new(argv).sudo(true).timeout(TIMEOUT)
}

/// Run `args` in the node's running etcd container.
async fn in_container(
    r: &Remote,
    args: &[&str],
    timeout: Duration,
) -> Result<Output, KubeadmError> {
    let ps = r
        .exec(crictl(&[
            "ps", "--name", "^etcd$", "--state", "Running", "-q",
        ]))
        .await?
        .stdout_str();
    let Some(container) = ps.split_whitespace().next() else {
        return Err(unclear(&r.name, "no etcd container runs"));
    };
    let mut argv = vec!["exec", container];
    argv.extend_from_slice(args);
    let out = r.transport.exec(&crictl(&argv).timeout(timeout)).await;
    Ok(out.map_err(kiti_nodes::NodesError::from)?)
}

/// `etcdctl <args>` against `endpoints` in the node's running etcd
/// container.
async fn etcdctl(
    r: &Remote,
    endpoints: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<Output, KubeadmError> {
    let endpoints = format!("--endpoints={endpoints}");
    let mut argv = vec![
        "etcdctl",
        &endpoints,
        "--cacert=/etc/kubernetes/pki/etcd/ca.crt",
        "--cert=/etc/kubernetes/pki/etcd/server.crt",
        "--key=/etc/kubernetes/pki/etcd/server.key",
        "-w",
        "json",
    ];
    argv.extend_from_slice(args);
    in_container(r, &argv, timeout).await
}

fn stderr(out: &Output) -> String {
    kiti_core::redact::redact(String::from_utf8_lossy(&out.stderr).trim()).into()
}

/// The members, asked from the etcd member on `r`. etcd answers this only
/// with a quorum, and a learner not at all.
async fn members(r: &Remote) -> Result<Vec<Member>, KubeadmError> {
    let out = etcdctl(r, LOCAL, &["member", "list"], TIMEOUT).await?;
    if !out.success() {
        return Err(unclear(
            &r.name,
            format!("`etcdctl member list` failed: {}", stderr(&out)),
        ));
    }
    let list: MemberList = serde_json::from_slice(&out.stdout)
        .map_err(|e| unclear(&r.name, format!("`etcdctl member list`: {e}")))?;
    Ok(list.members)
}

pub(crate) async fn view(r: &Remote) -> Result<View, KubeadmError> {
    let members = members(r).await?;
    let voters = || {
        members
            .iter()
            .filter(|m| !m.learner)
            .filter_map(|m| m.client_urls.first().map(|u| (m.id, u.as_str())))
    };
    let urls: Vec<&str> = voters().map(|(_, u)| u).collect();
    if urls.is_empty() {
        return Err(unclear(&r.name, "no etcd member has a client URL"));
    }
    // Exits non-zero when one is unhealthy, with the same answer.
    let out = etcdctl(r, &urls.join(","), &["endpoint", "health"], TIMEOUT).await?;
    let health: Vec<Health> = serde_json::from_slice(&out.stdout).map_err(|e| {
        unclear(
            &r.name,
            format!("`etcdctl endpoint health`: {e}; {}", stderr(&out)),
        )
    })?;
    let healthy = voters()
        .filter(|(_, u)| health.iter().any(|h| h.endpoint == *u && h.health))
        .map(|(id, _)| id)
        .collect();
    Ok(View { members, healthy })
}

/// The first clear answer from `nodes`, and who gave it.
pub(crate) async fn ask<'a>(
    nodes: &[&'a ClusterNode],
) -> Result<(&'a ClusterNode, View), KubeadmError> {
    let mut last = None;
    for n in nodes {
        match view(&n.remote).await {
            Ok(v) => return Ok((*n, v)),
            Err(e) => {
                tracing::warn!(node = %n.node.name, error = %e, "no answer about etcd");
                last = Some(e);
            }
        }
    }
    Err(last.unwrap_or(KubeadmError::LastControlPlane))
}

/// Remove member `id` through the member on `r`; an error unless it is
/// gone afterwards.
pub(crate) async fn remove(r: &Remote, id: u64) -> Result<(), KubeadmError> {
    let hex = format!("{id:x}");
    let out = etcdctl(r, LOCAL, &["member", "remove", &hex], TIMEOUT).await?;
    if members(r).await?.iter().any(|m| m.id == id) {
        return Err(unclear(
            &r.name,
            format!("etcd member {hex} was not removed: {}", stderr(&out)),
        ));
    }
    Ok(())
}

/// Save a snapshot of the member on `r` at `path`, which its container must
/// see, check it and return its revision.
pub(crate) async fn save(r: &Remote, path: &str) -> Result<i64, KubeadmError> {
    let failed = |what: &str, out: &Output| {
        KubeadmError::Nodes(NodesError::Exec(kiti_exec::ExecError::Failed {
            target: r.name.clone(),
            argv: what.to_owned(),
            code: out.code,
            stderr: stderr(out),
        }))
    };
    let out = etcdctl(r, LOCAL, &["snapshot", "save", path], SNAPSHOT_TIMEOUT).await?;
    if !out.success() {
        return Err(failed("etcdctl snapshot save", &out));
    }
    // Reads the whole database, checking its structure.
    let status = ["etcdutl", "-w", "json", "snapshot", "status", path];
    let out = in_container(r, &status, SNAPSHOT_TIMEOUT).await?;
    match snapshot_revision(&out.stdout) {
        Some(revision) if out.success() => Ok(revision),
        _ => Err(failed("etcdutl snapshot status", &out)),
    }
}

/// The revision in the answer of `etcdutl -w json snapshot status`.
pub(crate) fn snapshot_revision(status: &[u8]) -> Option<i64> {
    let v: serde_json::Value = serde_json::from_slice(status).ok()?;
    v["revision"].as_i64()
}

/// The revision of the member on `r`, if it answers; it needs no quorum.
pub(crate) async fn revision(r: &Remote) -> Option<i64> {
    let out = etcdctl(r, LOCAL, &["endpoint", "status"], TIMEOUT)
        .await
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    v[0]["Status"]["header"]["revision"].as_i64()
}

/// The value of `flag` in etcd's static pod manifest.
pub(crate) fn manifest_flag<'a>(manifest: &'a str, flag: &str) -> Option<&'a str> {
    manifest.lines().find_map(|l| {
        let value = l.trim().strip_prefix("- --")?.strip_prefix(flag)?;
        value.strip_prefix('=').map(str::trim)
    })
}

/// The `--name` in etcd's static pod manifest.
pub(crate) fn manifest_name(manifest: &str) -> Option<&str> {
    manifest_flag(manifest, "name")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As etcd 3.6 prints it: IDs beyond `i64`, `isLearner` only when true,
    /// no name or client URLs for a member that never started.
    const LIST: &str = r#"{"header":{"cluster_id":14841639068965178418,"member_id":10276657743932975437,"raft_term":3},"members":[{"ID":10276657743932975437,"name":"cp-1","peerURLs":["https://10.0.0.1:2380"],"clientURLs":["https://10.0.0.1:2379"]},{"ID":18446744073709551615,"name":"cp-2","peerURLs":["https://[fd00::2]:2380"],"clientURLs":["https://[fd00::2]:2379"],"isLearner":true},{"ID":7,"peerURLs":["https://10.0.0.3:2380"]}]}"#;

    fn listed() -> Vec<Member> {
        serde_json::from_str::<MemberList>(LIST).unwrap().members
    }

    /// Voters 1..=`voters`, of which `healthy` answer.
    fn cluster(voters: u64, healthy: &[u64]) -> View {
        View {
            members: (1..=voters)
                .map(|id| Member {
                    id,
                    name: format!("cp-{id}"),
                    peer_urls: vec![format!("https://10.0.0.{id}:2380")],
                    client_urls: vec![format!("https://10.0.0.{id}:2379")],
                    learner: false,
                })
                .collect(),
            healthy: healthy.iter().copied().collect(),
        }
    }

    #[test]
    fn member_list_json() {
        let m = listed();
        assert_eq!(m[0].id, 10_276_657_743_932_975_437);
        assert_eq!(m[1].id, u64::MAX);
        assert!(!m[0].learner && m[1].learner);
        assert_eq!(m[2].label(), "7 (never started)");
        let h: Vec<Health> = serde_json::from_str(
            r#"[{"endpoint":"https://10.0.0.1:2379","health":true,"took":"9.1ms"},{"endpoint":"https://10.0.0.3:2379","health":false,"took":"5.0s","error":"context deadline exceeded"}]"#,
        )
        .unwrap();
        assert!(h[0].health && !h[1].health);
    }

    #[test]
    fn members_are_found_by_name_or_address() {
        let v = View {
            members: listed(),
            healthy: BTreeSet::new(),
        };
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert_eq!(v.find(&["x"], ip("fd00::2")), Ok(Some(u64::MAX)));
        assert_eq!(v.find(&["x"], ip("10.0.0.3")), Ok(Some(7)));
        assert_eq!(v.find(&["x", "cp-2"], ip("10.9.9.9")), Ok(Some(u64::MAX)));
        assert_eq!(v.find(&["x"], ip("10.9.9.9")), Ok(None));
        assert!(v.find(&["cp-1"], ip("10.0.0.3")).is_err());
        let manifest = "    - etcd\n    - --listen-metrics-urls=x\n    - --name=host-7\n";
        assert_eq!(manifest_name(manifest), Some("host-7"));
    }

    #[test]
    fn healthy_voters_left_must_be_a_majority() {
        assert_eq!(cluster(3, &[1, 2, 3]).check_removal(&[2]), Ok(()));
        assert_eq!(cluster(2, &[1, 2]).check_removal(&[2]), Ok(()));
        assert_eq!(cluster(1, &[1]).check_removal(&[1]), Err(Refusal::Last));
        // The dead one may go, a healthy one may not.
        assert_eq!(cluster(3, &[1, 2]).check_removal(&[3]), Ok(()));
        assert_eq!(
            cluster(3, &[1, 2]).check_removal(&[2]),
            Err(Refusal::Quorum {
                member: "cp-2".into(),
                healthy: 1,
                voters: 2,
                sick: vec!["cp-3".into()],
            })
        );
        assert_eq!(cluster(2, &[1]).check_removal(&[1]), Err(Refusal::Last));
        // Several: every step counts.
        assert_eq!(cluster(5, &[1, 2, 3, 4, 5]).check_removal(&[4, 5]), Ok(()));
        assert!(matches!(
            cluster(5, &[1, 2, 3]).check_removal(&[2, 4]),
            Err(Refusal::Quorum { .. })
        ));
        assert_eq!(cluster(5, &[1, 2, 3]).check_removal(&[4, 2]), Ok(()));
        assert_eq!(
            cluster(3, &[1, 2, 3]).check_removal(&[2, 3]),
            Err(Refusal::TooMany {
                removing: 2,
                total: 3
            })
        );
        // Not a member: nothing to check.
        assert_eq!(cluster(1, &[1]).check_removal(&[9]), Ok(()));
    }

    #[test]
    fn a_learner_does_not_count() {
        let mut v = cluster(2, &[1, 2]);
        v.members[1].learner = true;
        assert_eq!(v.check_removal(&[1]), Err(Refusal::Last));
        assert_eq!(v.check_removal(&[2]), Ok(()));
    }
}

// SPDX-License-Identifier: Apache-2.0
//! Snapshots of the cluster's etcd.

use std::path::Path;

use kiti_api::v1alpha1::Role;
use kiti_nodes::snapshot::{self, SnapshotError, SnapshotInfo, SnapshotReport};
use kiti_nodes::{ClusterNode, Remote};

use crate::render::VERSION_FILE;
use crate::{ETCD_MANIFEST, Kubeadm, KubeadmError, etcd, etcd_files, release};

/// etcd's data directory, on the node and in its container alike: the only
/// place both can write to.
const ETCD_DIR: &str = "/var/lib/etcd";
const DB: &str = "/var/lib/etcd/member/snap/db";
const STAGE: &str = "/var/lib/etcd/kiti-snapshot";
const SNAPSHOT: &str = "/var/lib/etcd/kiti-snapshot/snapshot.db";
/// Names the cluster: it stays the same until the cluster is built again.
const CA: &str = "/etc/kubernetes/pki/ca.crt";

impl Kubeadm {
    /// Save a snapshot of etcd, taken on the first of `nodes` whose member
    /// is healthy, to `to` (default: `.kiti/snapshots`).
    pub async fn snapshot(
        &self,
        nodes: &[ClusterNode],
        to: Option<&Path>,
    ) -> Result<SnapshotReport, KubeadmError> {
        let dst = snapshot::destination(&self.ws, &self.name, to)?;
        let mut reasons = Vec::new();
        for n in nodes.iter().filter(|n| n.node.has_role(Role::ControlPlane)) {
            match check_member(n).await {
                Ok(()) => {
                    tracing::info!(node = %n.node.name, "taking an etcd snapshot");
                    let r = &n.remote;
                    let res = self.save(r, &dst).await;
                    if let Err(e) = r.remove(&[STAGE]).await {
                        tracing::warn!(node = %n.node.name, error = %e, "the snapshot is still on the node: delete {STAGE}");
                    }
                    return res;
                }
                Err(reason) => reasons.push(reason),
            }
        }
        Err(SnapshotError::NoHealthy(reasons).into())
    }

    async fn save(&self, r: &Remote, dst: &Path) -> Result<SnapshotReport, KubeadmError> {
        r.remove(&[STAGE]).await?;
        let size = snapshot::remote_size(r, DB).await?.unwrap_or_default();
        snapshot::check_space(r, ETCD_DIR, size).await?;
        r.mkdir(STAGE, 0o700).await?;
        let revision = etcd::save(r, SNAPSHOT).await?;
        let info = SnapshotInfo {
            cluster: self.name.clone(),
            provider: "kubeadm".into(),
            version: self.installed(r).await?,
            node: r.name.clone(),
            ca: ca(r).await?,
            taken_at: snapshot::unix_time().as_secs(),
            size: 0,
            sha256: String::new(),
            revision: Some(revision),
        };
        Ok(snapshot::fetch(r, SNAPSHOT, dst, info).await?)
    }

    /// The Kubernetes version on the node; the kit's where a node joined by
    /// hand does not say.
    async fn installed(&self, r: &Remote) -> Result<String, KubeadmError> {
        Ok(match r.read(VERSION_FILE).await? {
            Some(v) => String::from_utf8_lossy(&v).trim().to_owned(),
            None => release::release(self.spec.version.as_deref())?
                .version
                .to_owned(),
        })
    }
}

async fn ca(r: &Remote) -> Result<String, KubeadmError> {
    Ok(r.sha256(CA).await?.ok_or_else(|| SnapshotError::Missing {
        node: r.name.clone(),
        path: CA.into(),
    })?)
}

/// Why the node's etcd member cannot give a snapshot. A member cut off from
/// the others still would, but an old one.
async fn check_member(n: &ClusterNode) -> Result<(), String> {
    let name = &n.node.name;
    let failed = |e: KubeadmError| format!("{name}: {e}");
    if !etcd_files(n).await.map_err(failed)?.complete {
        return Err(format!("{name}: no etcd member is on it"));
    }
    let view = match etcd::view(&n.remote).await {
        Ok(v) => v,
        Err(KubeadmError::EtcdUnclear { reason, .. }) => return Err(format!("{name}: {reason}")),
        Err(e) => return Err(failed(e)),
    };
    let manifest = n.remote.read(ETCD_MANIFEST).await;
    let manifest = manifest.map_err(|e| failed(e.into()))?.unwrap_or_default();
    let manifest = String::from_utf8_lossy(&manifest);
    let mut names = vec![name.as_str()];
    names.extend(etcd::manifest_name(&manifest));
    match view.find(&names, n.node.address) {
        Ok(Some(id)) if view.healthy.contains(&id) => Ok(()),
        Ok(_) => Err(format!("{name}: its etcd member is not healthy")),
        Err(e) => Err(format!("{name}: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::fake::{Fake, etcd};
    use crate::tests::{as_nodes, cluster, control_planes, set};

    use super::*;

    fn with_ca(fakes: &[Arc<Fake>]) {
        for f in fakes {
            f.touch(CA);
        }
    }

    #[tokio::test]
    async fn a_healthy_member_is_asked_and_cleaned_up() {
        let d = tempfile::tempdir().unwrap();
        let k = cluster(d.path());
        let members = etcd(3);
        set(&members, 1, |m| m.healthy = false);
        let fakes = control_planes(&members);
        with_ca(&fakes);
        let r = k.snapshot(&as_nodes(&fakes), None).await.unwrap();
        assert_eq!(r.info.node, "cp-2");
        assert_eq!((r.info.size, r.info.revision), (4096 + 32, Some(42)));
        assert_eq!(r.info.version, "v1.35.12");
        assert!(r.path.starts_with(d.path().join(".kiti/snapshots")));
        assert!(!fakes[1].has(STAGE) && !fakes[0].ran("snapshot"));

        let to = d.path().join("x.db");
        *fakes[1].cut.lock().unwrap() = Some(100);
        let e = k.snapshot(&as_nodes(&fakes), Some(&to)).await.unwrap_err();
        assert!(
            matches!(&e, KubeadmError::Snapshot(SnapshotError::Transfer { .. })),
            "{e}"
        );
        assert!(!to.exists() && !fakes[1].has(STAGE));
    }

    #[tokio::test]
    async fn no_snapshot_without_a_quorum() {
        let d = tempfile::tempdir().unwrap();
        let k = cluster(d.path());
        let members = etcd(3);
        for id in [1, 2] {
            set(&members, id, |m| m.healthy = false);
        }
        let fakes = control_planes(&members);
        let e = k.snapshot(&as_nodes(&fakes), None).await.unwrap_err();
        let KubeadmError::Snapshot(SnapshotError::NoHealthy(reasons)) = &e else {
            panic!("{e}");
        };
        assert_eq!(reasons.len(), 3, "{e}");
        assert!(!fakes[2].ran("snapshot"));
    }
}

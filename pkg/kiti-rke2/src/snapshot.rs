// SPDX-License-Identifier: Apache-2.0
//! Snapshots of the cluster's etcd, with RKE2's own commands.

use std::path::Path;
use std::time::Duration;

use kiti_exec::Cmd;
use kiti_nodes::snapshot::{self, SnapshotError, SnapshotInfo, SnapshotReport};
use kiti_nodes::{ClusterNode, NodesError, Remote};

use crate::config::{BIN, KUBECONFIG, STAGE_DIR, is_server};
use crate::{Rke2, Rke2Error, release};

/// For commands that read or write the whole database.
const SNAPSHOT_TIMEOUT: Duration = Duration::from_mins(10);

/// Where the snapshot is while it is on the node.
fn stage() -> String {
    format!("{STAGE_DIR}/snapshot")
}

impl Rke2 {
    /// A path below RKE2's data directory (`data-dir` in `config`).
    fn data(&self, path: &str) -> String {
        let dir = self.spec.config.get("data-dir").and_then(|v| v.as_str());
        let dir = dir.unwrap_or("/var/lib/rancher/rke2").trim_end_matches('/');
        format!("{dir}/{path}")
    }

    /// `kubectl <args>` against the API server on `r` itself.
    fn kubectl(&self, args: &[&str]) -> Vec<String> {
        let kubectl = self.data("bin/kubectl");
        let mut argv = vec![kubectl.as_str(), "--kubeconfig", KUBECONFIG];
        argv.push("--request-timeout=20s");
        argv.extend_from_slice(args);
        argv.into_iter().map(str::to_owned).collect()
    }

    /// Save a snapshot of etcd, taken on the first of `nodes` that is a
    /// healthy server, to `to` (default: `.kiti/snapshots`).
    pub async fn snapshot(
        &self,
        nodes: &[ClusterNode],
        to: Option<&Path>,
    ) -> Result<SnapshotReport, Rke2Error> {
        let dst = snapshot::destination(&self.ws, &self.name, to)?;
        let mut reasons = Vec::new();
        for n in nodes.iter().filter(|n| is_server(&n.node)) {
            let name = &n.node.name;
            match self.check_server(&n.remote).await {
                Ok(None) => {
                    tracing::info!(node = %name, "taking an etcd snapshot");
                    let r = &n.remote;
                    let res = self.save(r, &dst).await;
                    if let Err(e) = r.remove(&[&stage()]).await {
                        tracing::warn!(node = %name, error = %e, "the snapshot is still on the node: delete {}", stage());
                    }
                    return res;
                }
                Ok(Some(reason)) => reasons.push(format!("{name}: {reason}")),
                Err(e) => reasons.push(format!("{name}: {e}")),
            }
        }
        Err(SnapshotError::NoHealthy(reasons).into())
    }

    /// Why the server cannot give a snapshot. A member cut off from the
    /// others still would, but an old one: its API server tells.
    async fn check_server(&self, r: &Remote) -> Result<Option<&'static str>, NodesError> {
        if !r.is_active("rke2-server").await? {
            return Ok(Some("rke2-server is not active"));
        }
        let ready = self.kubectl(&["get", "--raw", "/readyz/etcd"]);
        Ok((!r.probe(ready).await?).then_some("its etcd is not ready"))
    }

    async fn save(&self, r: &Remote, dst: &Path) -> Result<SnapshotReport, Rke2Error> {
        let stage = stage();
        r.remove(&[&stage]).await?;
        r.mkdir(&stage, 0o700).await?;
        let db = self.data("server/db/etcd/member/snap/db");
        let size = snapshot::remote_size(r, &db).await?.unwrap_or_default();
        snapshot::check_space(r, &stage, size).await?;
        // The kit's `config` may ask for compression or S3: not for this one.
        let save = [
            BIN,
            "etcd-snapshot",
            "save",
            "--name=kiti",
            &format!("--etcd-snapshot-dir={stage}"),
            "--etcd-snapshot-compress=false",
            "--etcd-s3=false",
        ];
        r.exec(Cmd::new(save).sudo(true).timeout(SNAPSHOT_TIMEOUT))
            .await?;
        // RKE2 appends the node and the time to the name.
        let found = r
            .run(["find", &stage, "-type", "f", "-name", "kiti-*"])
            .await?
            .stdout_str();
        let file = found.lines().next().ok_or_else(|| SnapshotError::Missing {
            node: r.name.clone(),
            path: format!("{stage}/kiti-*"),
        })?;
        let version = r.run([BIN, "--version"]).await?.stdout_str();
        let info = SnapshotInfo {
            cluster: self.name.clone(),
            provider: "rke2".into(),
            version: release::parse_version(&version)
                .map_or_else(|| self.version_label(), str::to_owned),
            node: r.name.clone(),
            ca: self.ca(r).await?,
            taken_at: snapshot::unix_time().as_secs(),
            size: 0,
            sha256: String::new(),
            revision: None,
        };
        Ok(snapshot::fetch(r, file, dst, info).await?)
    }

    /// SHA-256 of the cluster's CA certificate, which names the cluster.
    async fn ca(&self, r: &Remote) -> Result<String, Rke2Error> {
        let path = self.data("server/tls/server-ca.crt");
        let sha = r.sha256(&path).await?;
        Ok(sha.ok_or_else(|| SnapshotError::Missing {
            node: r.name.clone(),
            path,
        })?)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use kiti_api::v1alpha1::Role;

    use crate::fake::Fake;
    use crate::tests::cluster;

    use super::*;

    fn server() -> Arc<Fake> {
        let f = Fake::default();
        f.active.lock().unwrap().insert("rke2-server".into());
        f.touch("/var/lib/rancher/rke2/server/tls/server-ca.crt");
        Arc::new(f)
    }

    #[tokio::test]
    async fn a_ready_server_is_asked_and_cleaned_up() {
        let d = tempfile::tempdir().unwrap();
        let k = cluster(d.path());
        let (down, cut_off, well) = (Arc::new(Fake::default()), server(), server());
        *cut_off.fail_on.lock().unwrap() = Some("/readyz/etcd".into());
        let nodes = [
            down.node("cp-1", Role::ControlPlane),
            cut_off.node("cp-2", Role::ControlPlane),
            well.node("cp-3", Role::ControlPlane),
        ];
        let r = k.snapshot(&nodes, None).await.unwrap();
        assert_eq!((r.info.node.as_str(), r.info.size), ("cp-3", 4096 + 32));
        assert_eq!(r.info.version, "v1.34.13+rke2r1");
        assert!(!well.has(&stage()));
        assert!(!down.ran("etcd-snapshot") && !cut_off.ran("etcd-snapshot"));

        *well.cut.lock().unwrap() = Some(100);
        let to = d.path().join("x.db");
        let e = k.snapshot(&nodes, Some(&to)).await.unwrap_err();
        assert!(
            matches!(&e, Rke2Error::Snapshot(SnapshotError::Transfer { .. })),
            "{e}"
        );
        assert!(!to.exists() && !well.has(&stage()));

        let e = k.snapshot(&nodes[..2], Some(&to)).await.unwrap_err();
        assert!(e.to_string().contains("cp-1: rke2-server is not active"));
        assert!(e.to_string().contains("cp-2: its etcd is not ready"));
    }

    #[test]
    fn a_moved_data_directory_is_followed() {
        let d = tempfile::tempdir().unwrap();
        let mut k = cluster(d.path());
        assert_eq!(k.data("server/db"), "/var/lib/rancher/rke2/server/db");
        k.spec
            .config
            .insert("data-dir".into(), "/data/rke2/".into());
        assert_eq!(k.data("server/db"), "/data/rke2/server/db");
    }
}

// SPDX-License-Identifier: Apache-2.0
//! Snapshots of the cluster's etcd, and restoring them.
//!
//! A restore builds the new data directory next to the live one, so a bad
//! snapshot changes nothing. Then it takes the static pods away from the
//! kubelet, swaps the directories and puts the pods back. The old directory
//! stays on the node.

use std::path::Path;
use std::time::Duration;

use kiti_api::v1alpha1::Role;
use kiti_exec::Cmd;
use kiti_nodes::snapshot::{
    self, RestoreReport, SnapshotError, SnapshotFile, SnapshotInfo, SnapshotReport,
};
use kiti_nodes::{ClusterNode, NodesError, Remote};

use crate::render::{API_PORT, VERSION_FILE, host_port};
use crate::{
    ADMIN_CONF, ETCD_DATA, ETCD_MANIFEST, Kubeadm, KubeadmError, PATH, etcd, etcd_files,
    kubeadm_runs, release, survey,
};

/// etcd's data directory, on the node and in its container alike: the only
/// place both can write to.
const ETCD_DIR: &str = "/var/lib/etcd";
const DB: &str = "/var/lib/etcd/member/snap/db";
/// Where a snapshot is taken.
const STAGE: &str = "/var/lib/etcd/kiti-snapshot";
const SNAPSHOT: &str = "/var/lib/etcd/kiti-snapshot/snapshot.db";
/// Names the cluster: it stays the same until the cluster is built again.
const CA: &str = "/etc/kubernetes/pki/ca.crt";
/// Each restore builds the new data in a directory of its own: `etcdutl` of a
/// run whose connection was lost may still write to an earlier one.
const RESTORE_DIR: &str = "/var/lib/etcd/kiti-restore.XXXXXXXXXX";
/// How far a restore goes at least beyond the revisions it knows of: the live
/// etcd still writes until it is stopped.
const REVISION_GAP: i64 = 1_000_000;
const MANIFESTS: &str = "/etc/kubernetes/manifests";
/// Holds the manifests of [`CONTROL_PLANE`] while etcd's data is swapped.
const PARKED: &str = "/etc/kubernetes/kiti-restore";
/// Parking them restarts them all, the scheduler and the controller manager
/// too: none may keep what it cached from the old state.
const CONTROL_PLANE: [&str; 4] = [
    "etcd.yaml",
    "kube-apiserver.yaml",
    "kube-controller-manager.yaml",
    "kube-scheduler.yaml",
];
const ETCDUTL_TIMEOUT: Duration = Duration::from_mins(15);
const STOP_TIMEOUT: Duration = Duration::from_mins(3);
const API_TIMEOUT: Duration = Duration::from_mins(5);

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

    /// Replace the cluster's state with the snapshot `file`. The cluster must
    /// have one control plane among `nodes`; its etcd need not run.
    /// `other_cluster`: see [`SnapshotFile::check`].
    pub async fn restore(
        &self,
        nodes: &[ClusterNode],
        file: &SnapshotFile,
        other_cluster: bool,
    ) -> Result<RestoreReport, KubeadmError> {
        // An earlier restore was interrupted: the control plane is stopped, and
        // the state from before is not the one this run finds.
        let mut resumed = false;
        for n in nodes {
            resumed |= parked(&n.remote).await?;
        }
        let checked = self.check_restore(nodes, file, other_cluster).await;
        if checked.is_err() && resumed {
            tracing::warn!(
                "an interrupted restore left the control plane stopped, and it still is"
            );
        }
        let (n, revision) = checked?;
        let r = &n.remote;
        let old = format!(
            "{ETCD_DIR}/before-restore-{}",
            snapshot::unix_time().as_secs()
        );
        // An interrupted restore before this one may have moved it.
        let any_old = || format!("{ETCD_DIR}/before-restore-*");
        let unfinished = |source| SnapshotError::Unfinished {
            node: r.name.clone(),
            old: if resumed { any_old() } else { old.clone() },
            source: Box::new(source),
        };
        tracing::info!(node = %r.name, "building the new etcd data");
        let failed = |e| if resumed { unfinished(e) } else { e };
        let stage = &new_stage(r).await.map_err(|e| failed(e.into()))?;
        if let Err(e) = build_data(r, file, stage, revision).await {
            if let Err(e) = r.remove(&[stage]).await {
                tracing::warn!(node = %r.name, error = %e, "the snapshot is still on the node: delete {stage}");
            }
            return Err(failed(e).into());
        }

        tracing::info!(node = %r.name, "stopping the control plane and swapping etcd's data");
        if let Err(e) = swap(r, stage, &old).await {
            return Err(match undo(r, stage, &old).await {
                Ok(()) if resumed => unfinished(e),
                Ok(()) => SnapshotError::RolledBack {
                    node: r.name.clone(),
                    source: Box::new(e),
                },
                Err(undo) => {
                    tracing::warn!(node = %r.name, error = %undo, "cannot put the old state back");
                    unfinished(e)
                }
            }
            .into());
        }
        if let Err(e) = r.remove(&[stage, PARKED]).await {
            tracing::warn!(node = %r.name, error = %e, "the snapshot is still on the node: delete {stage}");
        }
        tracing::info!(node = %r.name, "waiting for the API server");
        let server = format!("https://{}", host_port(n.node.address, API_PORT));
        let ready = [
            "env",
            PATH,
            "kubectl",
            "--kubeconfig",
            ADMIN_CONF,
            "--server",
            &server,
            "--request-timeout=10s",
            "get",
            "--raw",
            "/readyz",
        ];
        if let Err(e) = r
            .wait_for("the API server's start", ready, API_TIMEOUT)
            .await
        {
            return Err(unfinished(e.into()).into());
        }
        Ok(RestoreReport {
            cluster: self.name.clone(),
            provider: "kubeadm".into(),
            node: r.name.clone(),
            snapshot: file.path.clone(),
            previous: if resumed {
                Some(any_old())
            } else {
                r.present(&old).await?.then_some(old)
            },
        })
    }

    /// The node to restore on, if everything is as it must be, and the
    /// revision of its etcd, if that answers.
    async fn check_restore<'a>(
        &self,
        nodes: &'a [ClusterNode],
        file: &SnapshotFile,
        other_cluster: bool,
    ) -> Result<(&'a ClusterNode, Option<i64>), KubeadmError> {
        let mut holding = Vec::new();
        for n in nodes.iter().filter(|n| n.node.has_role(Role::ControlPlane)) {
            if kubeadm_runs(n).await? {
                return Err(KubeadmError::StillRunning {
                    node: n.node.name.clone(),
                });
            }
            // Parked: an earlier restore was interrupted.
            if etcd_files(n).await?.any || parked(&n.remote).await? {
                holding.push(n);
            }
        }
        let n = match holding[..] {
            [n] => n,
            [] => {
                let first = nodes.first().map(|n| n.node.name.clone());
                return Err(KubeadmError::NotCreated(first.unwrap_or_default()));
            }
            _ => {
                let names = holding.iter().map(|n| n.node.name.clone()).collect();
                return Err(SnapshotError::SeveralControlPlanes(names).into());
            }
        };
        let r = &n.remote;
        survey(&[n], &[n]).await?;
        file.check(
            "kubeadm",
            &self.installed(r).await?,
            &ca(r).await?,
            other_cluster,
        )?;
        for path in [
            "/etc/kubernetes/pki/sa.key",
            "/etc/kubernetes/pki/etcd/ca.crt",
        ] {
            if !r.present(path).await? {
                return Err(missing(r, path).into());
            }
        }
        for f in CONTROL_PLANE {
            manifest(r, f).await?;
        }
        for unit in ["containerd", "kubelet"] {
            if !r.is_active(unit).await? {
                let what = format!("`{unit}` is not active: start it first");
                let node = r.name.clone();
                return Err(SnapshotError::NotReady { node, what }.into());
            }
        }
        // The kit may not list every member. A dead etcd cannot be asked.
        match etcd::view(r).await {
            Ok(v) if v.members.len() > 1 => {
                let names = v.members.into_iter().map(|m| m.name).collect();
                return Err(SnapshotError::SeveralControlPlanes(names).into());
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(node = %r.name, error = %e, "etcd does not tell its members: a control plane that the kit does not list must not run any more");
            }
        }
        let revision = etcd::revision(r).await;
        // The upload and the data built from it.
        snapshot::check_space(r, ETCD_DIR, file.size.saturating_mul(2)).await?;
        Ok((n, revision))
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
    Ok(r.sha256(CA).await?.ok_or_else(|| missing(r, CA))?)
}

fn missing(r: &Remote, path: &str) -> SnapshotError {
    SnapshotError::Missing {
        node: r.name.clone(),
        path: path.to_owned(),
    }
}

/// The static pod manifest `file`, also while it is parked.
async fn manifest(r: &Remote, file: &str) -> Result<String, SnapshotError> {
    for dir in [MANIFESTS, PARKED] {
        let path = format!("{dir}/{file}");
        if r.present(&path).await? {
            let data = r.read(&path).await?.unwrap_or_default();
            return Ok(String::from_utf8_lossy(&data).into_owned());
        }
    }
    Err(missing(r, &format!("{MANIFESTS}/{file}")))
}

/// For the restart of one kubelet.
const KUBELET_TIMEOUT: Duration = Duration::from_mins(2);

/// Restart the kubelet on `nodes`; static pods and containers keep running. A
/// pod deleted after the snapshot is back with its old UID, which a kubelet that
/// saw it end neither runs nor cleans up again. The restore itself is done: a
/// node where this fails is only named.
pub async fn restart_kubelets(nodes: &[ClusterNode]) {
    for n in nodes {
        let restart = n.remote.systemctl(&["restart", "kubelet"]);
        let error = match tokio::time::timeout(KUBELET_TIMEOUT, restart).await {
            Ok(Ok(_)) => None,
            Ok(Err(e)) => Some(e.to_string()),
            Err(_) => Some("no answer".to_owned()),
        };
        if let Some(e) = error {
            tracing::warn!(node = %n.node.name, error = %e, "the kubelet did not restart: run `systemctl restart kubelet` on this node, or pods may stay Terminating");
        }
    }
}

/// Whether a restore was interrupted while the control plane was stopped.
pub(crate) async fn parked(r: &Remote) -> Result<bool, NodesError> {
    for f in CONTROL_PLANE {
        if r.present(&format!("{PARKED}/{f}")).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A new directory like [`RESTORE_DIR`]; those of interrupted runs go.
async fn new_stage(r: &Remote) -> Result<String, NodesError> {
    let find = ["find", "-H", ETCD_DIR, "-mindepth", "1", "-maxdepth", "1"];
    let delete = [
        "-name",
        "kiti-restore.*",
        "-exec",
        "rm",
        "-rf",
        "--",
        "{}",
        "+",
    ];
    r.run(find.into_iter().chain(delete)).await?;
    let out = r.run(["mktemp", "-d", "--", RESTORE_DIR]).await?;
    Ok(out.stdout_str().trim().to_owned())
}

/// What to add to the revision of a snapshot at `snapshot`. Clients watch from
/// the last revision they saw, so it must not go back, not even below that of
/// an earlier restore. Each one goes to the time in milliseconds, which grows
/// faster than etcd's revisions do. `live`: the revision of the etcd that is
/// replaced; it counts if the clock was turned back.
fn bump(snapshot: i64, live: Option<i64>, now_ms: i64) -> i64 {
    let seen = snapshot.max(live.unwrap_or_default());
    now_ms.max(seen.saturating_add(REVISION_GAP)) - snapshot
}

/// Upload the snapshot to `stage` and turn it into `<stage>/data/member`, which
/// `etcdutl` verifies again. It runs from the node's etcd image, but not in the
/// etcd container: that one may be what is broken. It only sees `stage`.
async fn build_data(
    r: &Remote,
    file: &SnapshotFile,
    stage: &str,
    live: Option<i64>,
) -> Result<(), SnapshotError> {
    let text = manifest(r, "etcd.yaml").await?;
    let flag = |name: &str| {
        etcd::manifest_flag(&text, name)
            .ok_or_else(|| missing(r, &format!("{ETCD_MANIFEST}: --{name}")))
    };
    let (name, peer) = (flag("name")?, flag("initial-advertise-peer-urls")?);
    let image = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("image:"))
        .map(str::trim)
        .ok_or_else(|| missing(r, &format!("{ETCD_MANIFEST}: image")))?;
    let path = format!("{stage}/snapshot.db");
    file.upload(r, &path).await?;
    let id = stage.rsplit('/').next().unwrap_or_default();
    let etcdutl = async |step: &str, args: &[&str]| {
        let mount = format!("--mount=type=bind,src={stage},dst={stage},options=rbind:rw");
        let id = format!("{id}-{step}");
        let mut argv = vec!["env", PATH, "ctr", "--namespace=k8s.io", "run", "--rm"];
        argv.extend([&mount, image, &id, "/usr/local/bin/etcdutl"]);
        argv.extend(args);
        r.exec(Cmd::new(argv).sudo(true).timeout(ETCDUTL_TIMEOUT))
            .await
    };
    let status = etcdutl("status", &["-w", "json", "snapshot", "status", &path]).await?;
    let revision =
        etcd::snapshot_revision(&status.stdout).ok_or_else(|| SnapshotError::Corrupt {
            path: file.path.clone(),
            reason: "`etcdutl snapshot status` does not tell its revision".into(),
        })?;
    let now = i64::try_from(snapshot::unix_time().as_millis()).unwrap_or_default();
    let restore = [
        "snapshot",
        "restore",
        &path,
        &format!("--data-dir={stage}/data"),
        &format!("--name={name}"),
        &format!("--initial-cluster={name}={peer}"),
        &format!("--initial-advertise-peer-urls={peer}"),
        &format!("--bump-revision={}", bump(revision, live, now)),
        "--mark-compacted",
    ];
    etcdutl("restore", &restore).await?;
    let data = format!("{stage}/data/member");
    if !r.present(&data).await? {
        return Err(missing(r, &data));
    }
    Ok(())
}

/// Move those of the [`CONTROL_PLANE`] manifests that are in `from` to `to`.
async fn move_manifests(r: &Remote, from: &str, to: &str) -> Result<(), NodesError> {
    let mut argv = vec!["mv".to_owned(), "-t".into(), to.into(), "--".into()];
    for f in CONTROL_PLANE {
        let path = format!("{from}/{f}");
        if r.present(&path).await? {
            argv.push(path);
        }
    }
    if argv.len() > 4 {
        r.run(argv).await?;
    }
    Ok(())
}

async fn rename(r: &Remote, from: &str, to: &str) -> Result<(), NodesError> {
    r.run(["mv", "-T", "--", from, to]).await.map(drop)
}

/// Stop the control plane, move etcd's data to `old` and the new data in its
/// place, start the control plane.
async fn swap(r: &Remote, stage: &str, old: &str) -> Result<(), SnapshotError> {
    r.mkdir(PARKED, 0o700).await?;
    move_manifests(r, MANIFESTS, PARKED).await?;
    wait_stopped(r).await?;
    if r.present(ETCD_DATA).await? {
        r.mkdir(old, 0o700).await?;
        rename(r, ETCD_DATA, &format!("{old}/member")).await?;
    }
    rename(r, &format!("{stage}/data/member"), ETCD_DATA).await?;
    Ok(move_manifests(r, PARKED, MANIFESTS).await?)
}

/// Put back what [`swap`] did before it failed.
async fn undo(r: &Remote, stage: &str, old: &str) -> Result<(), SnapshotError> {
    let refuse = |what: &str| SnapshotError::NotReady {
        node: r.name.clone(),
        what: what.to_owned(),
    };
    let kept = format!("{old}/member");
    if r.present(&kept).await? {
        if !r.present(&format!("{PARKED}/etcd.yaml")).await? {
            return Err(refuse("etcd may already run on the restored data"));
        }
        r.remove(&[ETCD_DATA]).await?;
        rename(r, &kept, ETCD_DATA).await?;
        r.remove(&[old]).await?;
    }
    // Without data etcd would start an empty cluster, and the kubelets would
    // stop every pod.
    if !r.present(ETCD_DATA).await? {
        return Err(refuse("etcd has no data to start with"));
    }
    move_manifests(r, PARKED, MANIFESTS).await?;
    Ok(r.remove(&[stage, PARKED]).await?)
}

/// Wait until the kubelet took the pods of etcd and the API server down
/// (their sandboxes: a crashing container is not always there).
async fn wait_stopped(r: &Remote) -> Result<(), NodesError> {
    let deadline = tokio::time::Instant::now() + STOP_TIMEOUT;
    for component in ["etcd", "kube-apiserver"] {
        let label = format!("component={component}");
        loop {
            let pods = ["pods", "--label", &label, "--state", "Ready", "-q"];
            let out = r.exec(etcd::crictl(&pods)).await?;
            if out.stdout_str().trim().is_empty() {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(NodesError::Timeout {
                    node: r.name.clone(),
                    what: format!("the stop of {component}"),
                    seconds: STOP_TIMEOUT.as_secs(),
                });
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
    Ok(())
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

    const POD: &str = "\
    - --initial-advertise-peer-urls=https://10.0.0.1:2380
    - --name=host-1
    image: registry.k8s.io/etcd:3.6.6-0
";
    const LIVE: &str = "/var/lib/etcd/member/live";
    const RESTORED: &str = "/var/lib/etcd/member/new";

    /// A cluster with one control plane, whose etcd `runs` or not.
    fn single(runs: bool) -> (Arc<Fake>, Vec<ClusterNode>) {
        let members = etcd(1);
        set(&members, 1, |m| m.healthy = runs);
        let fakes = control_planes(&members);
        with_ca(&fakes);
        let f = Arc::clone(&fakes[0]);
        for m in CONTROL_PLANE {
            f.touch(&format!("{MANIFESTS}/{m}"));
        }
        for p in ["pki/sa.key", "pki/etcd/ca.crt"] {
            f.touch(&format!("/etc/kubernetes/{p}"));
        }
        {
            let mut files = f.files.lock().unwrap();
            files.insert(ETCD_MANIFEST.into(), (POD.into(), 0o600));
            files.remove(ETCD_DATA);
        }
        f.touch(LIVE);
        let units = ["containerd", "kubelet"].map(str::to_owned);
        f.active.lock().unwrap().extend(units);
        (f, as_nodes(&fakes))
    }

    async fn snapshot_file(k: &Kubeadm) -> SnapshotFile {
        let (_, nodes) = single(true);
        let to = k.ws.root().join("s.db");
        k.snapshot(&nodes, Some(&to)).await.unwrap();
        SnapshotFile::open(&to).await.unwrap()
    }

    const STAGED: &str = "/var/lib/etcd/kiti-restore.a1";

    /// Another node with the same files, units and etcd.
    fn copy(f: &Fake) -> Fake {
        Fake {
            files: std::sync::Mutex::new(f.files.lock().unwrap().clone()),
            active: std::sync::Mutex::new(f.active.lock().unwrap().clone()),
            etcd: f.etcd.clone(),
            ..Fake::default()
        }
    }

    fn manifests(f: &Fake, dir: &str) -> usize {
        let files = CONTROL_PLANE.iter();
        files.filter(|m| f.has(&format!("{dir}/{m}"))).count()
    }

    #[tokio::test]
    async fn a_restore_keeps_the_old_data() {
        let d = tempfile::tempdir().unwrap();
        let k = cluster(d.path());
        let file = snapshot_file(&k).await;
        // Also when etcd is what is broken.
        for runs in [true, false] {
            let (f, nodes) = single(runs);
            let r = k.restore(&nodes, &file, false).await.unwrap();
            let old = r.previous.unwrap();
            assert!(f.has(&format!("{old}/member/live")));
            assert!(f.has(RESTORED) && !f.has(LIVE));
            assert_eq!(manifests(&f, MANIFESTS), 4);
            assert!(!f.has(STAGED) && !f.has(PARKED));
            let log = f.log.lock().unwrap();
            let run = log.iter().find(|l| l.contains("--mark-compacted")).unwrap();
            for part in [
                " registry.k8s.io/etcd:3.6.6-0 ",
                " --name=host-1 ",
                " --initial-cluster=host-1=https://10.0.0.1:2380 ",
            ] {
                assert!(run.contains(part), "{run}");
            }
            // Nothing stops before the new data is complete.
            let at = |t: &str| log.iter().position(|l| l.contains(t)).unwrap();
            assert!(at("--mark-compacted") < at("mv -t"), "{log:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_restore_leaves_a_way_back() {
        let d = tempfile::tempdir().unwrap();
        let k = cluster(d.path());
        let file = snapshot_file(&k).await;
        // Before anything live is touched.
        let (f, nodes) = single(true);
        *f.fail_on.lock().unwrap() = Some("etcdutl".into());
        let e = k.restore(&nodes, &file, false).await.unwrap_err();
        assert!(
            matches!(&e, KubeadmError::Snapshot(SnapshotError::Nodes(_))),
            "{e}"
        );
        assert!(f.has(LIVE) && !f.has(STAGED) && !f.ran("mv "));

        // In the middle: put back.
        for step in [
            "component=kube-apiserver",
            "mv -T -- /var/lib/etcd/kiti-restore.",
        ] {
            let (f, nodes) = single(true);
            *f.fail_on.lock().unwrap() = Some(step.into());
            let e = k.restore(&nodes, &file, false).await.unwrap_err();
            assert!(
                matches!(&e, KubeadmError::Snapshot(SnapshotError::RolledBack { .. })),
                "{step}: {e}"
            );
            assert!(f.has(LIVE) && !f.has(RESTORED), "{step}");
            assert_eq!(manifests(&f, MANIFESTS), 4, "{step}");
            assert!(!f.has(STAGED) && !f.has(PARKED), "{step}");
        }

        // The connection is lost in the middle: the next run finishes.
        let (f, nodes) = single(true);
        *f.drop_on.lock().unwrap() = Some("kiti-restore.a1/data/member /var".into());
        *f.fail_on.lock().unwrap() = Some("rm -rf -- /var/lib/etcd/member".into());
        let e = k.restore(&nodes, &file, false).await.unwrap_err();
        let KubeadmError::Snapshot(SnapshotError::Unfinished { old, .. }) = &e else {
            panic!("{e}");
        };
        let earlier = format!("{ETCD_DIR}/before-restore-1/member");
        f.rename(&format!("{old}/member"), &earlier);
        assert_eq!(manifests(&f, PARKED), 4);
        // Until then nothing starts etcd without data.
        *f.drop_on.lock().unwrap() = None;
        *f.fail_on.lock().unwrap() = Some("kiti-restore.a1/data/member /var".into());
        let e = k.restore(&nodes, &file, false).await.unwrap_err();
        assert!(
            matches!(&e, KubeadmError::Snapshot(SnapshotError::Unfinished { old, .. }) if old.ends_with('*')),
            "{e}"
        );
        assert_eq!(manifests(&f, PARKED), 4);
        *f.fail_on.lock().unwrap() = None;
        k.restore(&nodes, &file, false).await.unwrap();
        assert!(f.has(&format!("{earlier}/live")) && f.has(RESTORED));
        assert_eq!(manifests(&f, MANIFESTS), 4);

        // Interrupted after the swap: a second run that fails can only bring
        // back what the first one put there, and must not call it the old state.
        let (f, nodes) = single(true);
        *f.drop_on.lock().unwrap() = Some(format!("mv -t {MANIFESTS}"));
        *f.fail_on.lock().unwrap() = Some("rm -rf -- /var/lib/etcd/member".into());
        let e = k.restore(&nodes, &file, false).await.unwrap_err();
        let KubeadmError::Snapshot(SnapshotError::Unfinished { old, .. }) = &e else {
            panic!("{e}");
        };
        f.rename(old, &format!("{ETCD_DIR}/before-restore-1"));
        *f.drop_on.lock().unwrap() = None;
        for step in ["mktemp", "etcdutl", "kiti-restore.a1/data/member /var"] {
            *f.fail_on.lock().unwrap() = Some(step.into());
            let e = k.restore(&nodes, &file, false).await.unwrap_err();
            assert!(
                matches!(&e, KubeadmError::Snapshot(SnapshotError::Unfinished { old, .. }) if old.ends_with('*')),
                "{step}: {e}"
            );
        }

        // etcd runs on the new data already: it is not pulled away from it.
        let (f, _) = single(true);
        let half = Fake {
            half_unpark: true,
            ..copy(&f)
        };
        let half = [Arc::new(half)];
        let e = k.restore(&as_nodes(&half), &file, false).await;
        let Err(KubeadmError::Snapshot(SnapshotError::Unfinished { old, .. })) = e else {
            panic!("{e:?}");
        };
        assert!(half[0].has(RESTORED) && half[0].has(&format!("{old}/member/live")));

        // The API server does not come up: the old data is named.
        let (f, nodes) = single(true);
        *f.fail_on.lock().unwrap() = Some("/readyz".into());
        let e = k.restore(&nodes, &file, false).await.unwrap_err();
        let KubeadmError::Snapshot(SnapshotError::Unfinished { old, .. }) = &e else {
            panic!("{e}");
        };
        assert!(f.has(&format!("{old}/member/live")));
    }

    #[test]
    fn revisions_never_go_back() {
        let day = 86_400_000;
        let now = 1_767_000_000_000;
        // S, then S2 taken after that, then S again.
        let first = 42 + bump(42, Some(900), now);
        assert_eq!(first, now);
        let s2 = first + 500;
        let second = s2 + bump(s2, Some(s2 + 10), now + day);
        let third = 42 + bump(42, Some(second + 10), now + 2 * day);
        assert!(first < second && second < third);
        // The clock was turned back.
        assert!(42 + bump(42, Some(third), now) > third);
        assert!(third + bump(third, None, now) > third);
    }

    #[tokio::test]
    async fn the_revision_is_raised_past_what_clients_saw() {
        let d = tempfile::tempdir().unwrap();
        let k = cluster(d.path());
        let file = snapshot_file(&k).await;
        let (f, nodes) = single(true);
        // Far beyond the time: the snapshot, or the live etcd.
        let at = 9_000_000_000_000;
        *f.snapshot.lock().unwrap() = Some(at);
        k.restore(&nodes, &file, false).await.unwrap();
        assert!(f.ran(&format!(" --bump-revision={REVISION_GAP} --mark-compacted")));
        let (f, nodes) = single(true);
        *f.revision.lock().unwrap() = Some(at);
        k.restore(&nodes, &file, false).await.unwrap();
        let by = at + REVISION_GAP - 42;
        assert!(f.ran(&format!(" --bump-revision={by} --mark-compacted")));
    }

    #[tokio::test]
    async fn one_kubelet_that_fails_does_not_stop_the_others() {
        let fakes = control_planes(&etcd(3));
        *fakes[0].fail_on.lock().unwrap() = Some("restart kubelet".into());
        *fakes[1].drop_on.lock().unwrap() = Some("restart kubelet".into());
        restart_kubelets(&as_nodes(&fakes)).await;
        for f in &fakes {
            assert!(f.ran("systemctl restart kubelet"));
        }
    }

    #[tokio::test]
    async fn a_build_or_removal_does_not_touch_an_interrupted_restore() {
        let d = tempfile::tempdir().unwrap();
        let k = cluster(d.path());
        let (f, nodes) = single(true);
        for p in [ADMIN_CONF, crate::KUBELET_CONF] {
            f.touch(p);
        }
        f.rename(MANIFESTS, PARKED);
        f.rename(ETCD_DATA, "/var/lib/etcd/before-restore-1/member");
        let e = k.build(&crate::tests::access(), &nodes, &[]).await;
        assert!(matches!(e, Err(KubeadmError::RestoreInterrupted { .. })));
        assert!(!f.ran("init"));

        // Nor does a removal of the node: its only data would go with it.
        let e = k.remove_nodes(&nodes, &["cp-1".into()]).await;
        assert!(matches!(e, Err(KubeadmError::RestoreInterrupted { .. })));
        assert!(f.has("/var/lib/etcd/before-restore-1/member/live"));
    }

    #[tokio::test]
    async fn a_restore_checks_before_it_touches_the_node() {
        let d = tempfile::tempdir().unwrap();
        let k = cluster(d.path());
        let file = snapshot_file(&k).await;
        let untouched = |f: &Fake| {
            let log = f.log.lock().unwrap();
            let writes = ["put ", "mv ", "install ", "rm ", " ctr "];
            !log.iter().any(|l| writes.iter().any(|w| l.contains(w)))
        };

        // The cluster was built again: another CA.
        let (f, nodes) = single(true);
        let other = (b"another CA".to_vec(), 0o644);
        f.files.lock().unwrap().insert(CA.into(), other);
        let e = k.restore(&nodes, &file, false).await.unwrap_err();
        assert!(
            matches!(
                &e,
                KubeadmError::Snapshot(SnapshotError::OtherCluster { .. })
            ),
            "{e}"
        );
        assert!(untouched(&f));
        k.restore(&nodes, &file, true).await.unwrap();

        let (f, nodes) = single(true);
        *f.pgrep.lock().unwrap() = Some("0");
        let e = k.restore(&nodes, &file, false).await.unwrap_err();
        assert!(matches!(e, KubeadmError::StillRunning { .. }), "{e}");
        assert!(untouched(&f));

        let (f, nodes) = single(true);
        f.active.lock().unwrap().remove("kubelet");
        let e = k.restore(&nodes, &file, false).await.unwrap_err();
        assert!(
            matches!(&e, KubeadmError::Snapshot(SnapshotError::NotReady { .. })),
            "{e}"
        );
        assert!(untouched(&f));

        // Its keys are lost.
        for key in ["sa.key", "etcd/ca.crt"] {
            let (f, nodes) = single(true);
            let key = format!("/etc/kubernetes/pki/{key}");
            f.files.lock().unwrap().remove(&key);
            let e = k.restore(&nodes, &file, false).await.unwrap_err();
            assert!(
                matches!(&e, KubeadmError::Snapshot(SnapshotError::Missing { path, .. }) if *path == key),
                "{e}"
            );
            assert!(untouched(&f));
        }

        // Its disk is nearly full.
        let (f, _) = single(true);
        let full = [Arc::new(Fake {
            free: Some(1000),
            ..copy(&f)
        })];
        let e = k.restore(&as_nodes(&full), &file, false).await;
        assert!(matches!(
            e,
            Err(KubeadmError::Snapshot(SnapshotError::Space { .. }))
        ));
        assert!(untouched(&full[0]));

        // Several members, all in the kit or not.
        let fakes = control_planes(&etcd(2));
        with_ca(&fakes);
        let e = k.restore(&as_nodes(&fakes), &file, false).await;
        assert!(matches!(
            e,
            Err(KubeadmError::Snapshot(SnapshotError::SeveralControlPlanes(names))) if names.len() == 2
        ));
        let (f, _) = single(true);
        let two = Fake {
            etcd: Some((etcd(2), 1)),
            ..copy(&f)
        };
        let two = [Arc::new(two)];
        let e = k.restore(&as_nodes(&two), &file, false).await;
        assert!(matches!(
            e,
            Err(KubeadmError::Snapshot(SnapshotError::SeveralControlPlanes(
                _
            )))
        ));
        assert!(untouched(&two[0]));
    }
}

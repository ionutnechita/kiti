// SPDX-License-Identifier: Apache-2.0
//! etcd snapshots on the Day-0 host. `<name>.db` is the file etcd wrote;
//! `<name>.db.json` ([`SnapshotInfo`]) says which cluster it is from. A
//! snapshot holds every Secret of the cluster: both files are mode 0600.

use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use kiti_artifact::{Algorithm, Digest, Hasher};
use kiti_core::Workspace;
use kiti_core::fs::{MODE_DIR_PRIVATE, MODE_SECRET, ensure_dir, write_atomic};
use serde::{Deserialize, Serialize};

use crate::{NodesError, Remote};

/// etcd appends the SHA-256 of the database to a snapshot. The database
/// itself is a multiple of 512 bytes long.
const HASH_LEN: u64 = 32;
/// What must stay free on a node's disk: etcd stops when it is full.
const HEADROOM: u64 = 256 << 20;

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum SnapshotError {
    #[error("`{}` exists already", .0.display())]
    #[diagnostic(
        code(kiti::snapshot::exists),
        help("snapshots are never overwritten: choose another name, or delete it first")
    )]
    Exists(PathBuf),

    #[error("no control plane can give a snapshot:\n{}", .0.iter().map(|r| format!("  - {r}")).collect::<Vec<_>>().join("\n"))]
    #[diagnostic(
        code(kiti::snapshot::no_healthy),
        help("a snapshot needs a running etcd member that has a quorum")
    )]
    NoHealthy(Vec<String>),

    #[error("[{node}] the snapshot did not arrive intact: {reason}")]
    #[diagnostic(
        code(kiti::snapshot::transfer),
        help("nothing was kept; run `kiti cluster snapshot` again")
    )]
    Transfer { node: String, reason: String },

    #[error("[{node}] only {free_mib} MiB are free in `{path}`, {need_mib} MiB are needed")]
    #[diagnostic(
        code(kiti::snapshot::space),
        help("kiti stops here because etcd fails when its disk is full: free some space first")
    )]
    Space {
        node: String,
        path: String,
        free_mib: u64,
        need_mib: u64,
    },

    #[error("[{node}] `{path}` is missing")]
    #[diagnostic(code(kiti::snapshot::missing))]
    Missing { node: String, path: String },

    #[error("`{}` is not a usable snapshot: {reason}", path.display())]
    #[diagnostic(
        code(kiti::snapshot::corrupt),
        help(
            "the file is cut, damaged, compressed, or not from `kiti cluster snapshot`: use another one"
        )
    )]
    Corrupt { path: PathBuf, reason: String },

    #[error("cannot tell which cluster `{}` is from: `{}.json` is missing", .0.display(), .0.display())]
    #[diagnostic(
        code(kiti::snapshot::unknown_origin),
        help(
            "`kiti cluster snapshot` writes that file next to the snapshot: put it back, or pass `--other-cluster` if you are sure about the snapshot"
        )
    )]
    UnknownOrigin(PathBuf),

    #[error("the snapshot is from another cluster (kit `{cluster}`, node `{node}`)")]
    #[diagnostic(
        code(kiti::snapshot::other_cluster),
        help(
            "its CA is not this cluster's, also when the cluster was built again from the same kit. Read \"Restoring into another cluster\" in doc/clusters.md before you pass `--other-cluster`"
        )
    )]
    OtherCluster { cluster: String, node: String },

    #[error("the snapshot is from {snapshot}, the cluster runs {cluster}")]
    #[diagnostic(
        code(kiti::snapshot::version),
        help("a snapshot is only restored into the same provider and Kubernetes minor version")
    )]
    Version { snapshot: String, cluster: String },

    #[error("etcd runs on several control planes: {}", .0.join(", "))]
    #[diagnostic(
        code(kiti::snapshot::several_control_planes),
        help(
            "a restore needs a cluster with one: remove the others first and let them join again afterwards, see \"Several control planes\" in doc/clusters.md"
        )
    )]
    SeveralControlPlanes(Vec<String>),

    #[error("[{node}] {what}")]
    #[diagnostic(
        code(kiti::snapshot::not_ready),
        help("etcd's data on the node is as it was")
    )]
    NotReady { node: String, what: String },

    #[error("[{node}] the restore failed, and the state from before it is back in place")]
    #[diagnostic(code(kiti::snapshot::rolled_back))]
    RolledBack {
        node: String,
        #[source]
        source: Box<SnapshotError>,
    },

    #[error("[{node}] the restore did not finish, and the control plane may be stopped")]
    #[diagnostic(
        code(kiti::snapshot::unfinished),
        help(
            "the etcd data from before is kept on the node in {old}. Run the same `kiti cluster restore` again to finish, or follow \"Undoing a restore\" in doc/clusters.md"
        )
    )]
    Unfinished {
        node: String,
        old: String,
        #[source]
        source: Box<SnapshotError>,
    },

    #[error("I/O error on `{}`", path.display())]
    #[diagnostic(code(kiti::snapshot::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error(transparent)]
    #[diagnostic(transparent)]
    Nodes(#[from] NodesError),
}

/// Where a snapshot comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotInfo {
    /// The kit's name.
    pub cluster: String,
    pub provider: String,
    /// Kubernetes or distribution version of the cluster.
    pub version: String,
    /// The control plane it was taken on.
    pub node: String,
    /// SHA-256 of the cluster's CA certificate: the cluster's identity.
    pub ca: String,
    /// Unix seconds.
    pub taken_at: u64,
    pub size: u64,
    pub sha256: String,
    /// etcd's revision, where the node has a tool that tells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<i64>,
}

/// What `cluster snapshot` did.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotReport {
    pub path: PathBuf,
    #[serde(flatten)]
    pub info: SnapshotInfo,
}

/// What `cluster restore` did.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreReport {
    pub cluster: String,
    pub provider: String,
    pub node: String,
    pub snapshot: PathBuf,
    /// The etcd data from before, on the node.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
}

/// A snapshot to restore, found intact.
#[derive(Clone, Debug)]
pub struct SnapshotFile {
    pub path: PathBuf,
    pub size: u64,
    digest: Digest,
    /// `None`: nothing says where it is from.
    info: Option<SnapshotInfo>,
}

impl SnapshotFile {
    pub async fn open(path: &Path) -> Result<Self, SnapshotError> {
        let corrupt = |reason: String| SnapshotError::Corrupt {
            path: path.to_owned(),
            reason,
        };
        let got = inspect(path).await?;
        if !got.intact {
            return Err(corrupt(
                "the hash etcd ends a snapshot with is wrong".into(),
            ));
        }
        let about = suffixed(path, ".json");
        let info = match std::fs::read(&about) {
            Ok(json) => {
                let info: SnapshotInfo = serde_json::from_slice(&json)
                    .map_err(|e| corrupt(format!("`{}`: {e}", about.display())))?;
                if info.sha256 != got.sha256 {
                    let reason = format!("`{}` is about another file", about.display());
                    return Err(corrupt(reason));
                }
                Some(info)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(io(&about)(e)),
        };
        let digest = format!("sha256:{}", got.sha256);
        Ok(Self {
            path: path.to_owned(),
            size: got.size,
            digest: digest.parse().expect("a SHA-256"),
            info,
        })
    }

    /// Whether it may replace the state of the cluster with this provider,
    /// version and CA fingerprint. `other_cluster`: also when it is from
    /// another cluster, or does not tell.
    pub fn check(
        &self,
        provider: &str,
        version: &str,
        ca: &str,
        other_cluster: bool,
    ) -> Result<(), SnapshotError> {
        let Some(info) = &self.info else {
            if other_cluster {
                return Ok(());
            }
            return Err(SnapshotError::UnknownOrigin(self.path.clone()));
        };
        if info.provider != provider || minor(&info.version) != minor(version) {
            return Err(SnapshotError::Version {
                snapshot: format!("{} {}", info.provider, info.version),
                cluster: format!("{provider} {version}"),
            });
        }
        if info.ca != ca && !other_cluster {
            return Err(SnapshotError::OtherCluster {
                cluster: info.cluster.clone(),
                node: info.node.clone(),
            });
        }
        Ok(())
    }

    /// Copy it to `path` on the node and verify the copy.
    pub async fn upload(&self, r: &Remote, path: &str) -> Result<(), SnapshotError> {
        r.upload(&self.path, &self.digest, path, MODE_SECRET)
            .await?;
        if r.sha256(path).await?.as_deref() == Some(self.digest.hex()) {
            return Ok(());
        }
        Err(SnapshotError::NotReady {
            node: r.name.clone(),
            what: "the snapshot did not arrive intact".into(),
        })
    }
}

/// `v1.35` of `v1.35.12+rke2r1`.
fn minor(version: &str) -> Option<&str> {
    let (i, _) = version.match_indices('.').nth(1)?;
    Some(&version[..i])
}

/// Now, in Unix time.
pub fn unix_time() -> std::time::Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(suffix);
    p.into()
}

/// Where a new snapshot goes: `to` (a file, or an existing directory), else
/// `.kiti/snapshots`. Nothing may be there yet.
pub fn destination(ws: &Workspace, kit: &str, to: Option<&Path>) -> Result<PathBuf, SnapshotError> {
    let name = format!("{kit}-{}.db", unix_time().as_secs());
    let path = match to {
        Some(p) if p.is_dir() => p.join(name),
        Some(p) => p.to_owned(),
        None => {
            let dir = ws.state_dir().join("snapshots");
            ensure_dir(&dir, MODE_DIR_PRIVATE).map_err(io(&dir))?;
            dir.join(name)
        }
    };
    // Found out now, not after the snapshot was taken.
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty());
    let dir = dir.unwrap_or(Path::new("."));
    if !dir.is_dir() {
        return Err(io(dir)(std::io::ErrorKind::NotADirectory.into()));
    }
    for p in [path.clone(), suffixed(&path, ".json")] {
        if p.symlink_metadata().is_ok() {
            return Err(SnapshotError::Exists(p));
        }
    }
    Ok(path)
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> SnapshotError {
    let path = path.to_owned();
    move |source| SnapshotError::Io { path, source }
}

/// Size and SHA-256 of a snapshot file, and whether the hash etcd put at
/// its end is right.
struct Inspected {
    size: u64,
    sha256: String,
    intact: bool,
}

async fn inspect(path: &Path) -> Result<Inspected, SnapshotError> {
    let file = path.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut f = std::fs::File::open(file)?;
        let size = f.metadata()?.len();
        let mut hasher = Hasher::new(Algorithm::Sha256);
        let mut body = f.by_ref().take(size.saturating_sub(HASH_LEN));
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = body.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        let database = hasher.clone().finish();
        let mut tail = Vec::new();
        f.read_to_end(&mut tail)?;
        hasher.update(&tail);
        let tail = tail.iter().fold(String::new(), |mut hex, b| {
            let _ = write!(hex, "{b:02x}");
            hex
        });
        Ok(Inspected {
            size,
            sha256: hasher.finish().hex().to_owned(),
            intact: size > HASH_LEN && size % 512 == HASH_LEN && tail == database.hex(),
        })
    })
    .await
    .map_err(std::io::Error::other)
    .and_then(|r| r)
    .map_err(io(path))
}

/// Files of an unfinished copy: deleted when dropped, also by a signal.
struct Unfinished([PathBuf; 2]);

impl Drop for Unfinished {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Copy the snapshot at `src` on `r` to `dst` (see [`destination`]) and
/// verify it. `info` gets its size and hash. `dst` appears only once
/// everything is right.
pub async fn fetch(
    r: &Remote,
    src: &str,
    dst: &Path,
    mut info: SnapshotInfo,
) -> Result<SnapshotReport, SnapshotError> {
    let part = suffixed(dst, ".part");
    let about = suffixed(dst, ".json");
    let transfer = |reason: &str| SnapshotError::Transfer {
        node: r.name.clone(),
        reason: reason.to_owned(),
    };
    let want = r.sha256(src).await?.ok_or_else(|| SnapshotError::Missing {
        node: r.name.clone(),
        path: src.to_owned(),
    })?;
    match std::fs::remove_file(&part) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(&part)(e)),
        _ => {}
    }
    let unfinished = Unfinished([part.clone(), about.clone()]);
    r.transport
        .get_file(Path::new(src), &part, true)
        .await
        .map_err(NodesError::from)?;
    let got = inspect(&part).await?;
    if got.sha256 != want {
        return Err(transfer("its SHA-256 is not the one on the node"));
    }
    if !got.intact {
        return Err(transfer("the hash etcd stored in it is wrong"));
    }
    info.size = got.size;
    info.sha256 = got.sha256;
    std::fs::File::open(&part)
        .and_then(|f| f.sync_all())
        .map_err(io(&part))?;
    let json = serde_json::to_vec_pretty(&info).expect("plain data serializes");
    write_atomic(&about, &json, MODE_SECRET).map_err(io(&about))?;
    std::fs::rename(&part, dst).map_err(io(dst))?;
    std::mem::forget(unfinished);
    Ok(SnapshotReport {
        path: dst.to_owned(),
        info,
    })
}

/// Size of a file on the node; `None` if it cannot be told.
pub async fn remote_size(r: &Remote, path: &str) -> Result<Option<u64>, NodesError> {
    let cmd = kiti_exec::Cmd::new(["stat", "-c", "%s", "--", path]).sudo(true);
    let out = r.transport.exec(&cmd).await?;
    Ok(out.stdout_str().trim().parse().ok())
}

/// An error unless `bytes` fit into `dir` on the node with room to spare.
pub async fn check_space(r: &Remote, dir: &str, bytes: u64) -> Result<(), SnapshotError> {
    let out = r
        .run(["df", "--output=avail", "-B1", "--", dir])
        .await?
        .stdout_str();
    let Some(free) = out.lines().last().and_then(|l| l.trim().parse().ok()) else {
        tracing::warn!(node = %r.name, dir, "cannot tell how much space is free");
        return Ok(());
    };
    let need = bytes.saturating_add(HEADROOM);
    if need > free {
        return Err(SnapshotError::Space {
            node: r.name.clone(),
            path: dir.to_owned(),
            free_mib: free >> 20,
            need_mib: need >> 20,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use async_trait::async_trait;
    use kiti_exec::{Cmd, ExecError, Output, Transport};

    use super::*;

    /// A node with one file, which arrives as `sent`.
    #[derive(Debug, Default)]
    struct Node {
        /// The transfer never ends.
        hangs: bool,
        file: Vec<u8>,
        sent: Vec<u8>,
        free: u64,
    }

    #[async_trait]
    impl Transport for Node {
        fn target(&self) -> &'static str {
            "cp-1"
        }
        async fn exec(&self, cmd: &Cmd) -> Result<Output, ExecError> {
            let stdout = match cmd.argv[0].as_str() {
                "sha256sum" => sha(&self.file),
                "df" => format!("  Avail\n{}\n", self.free),
                other => panic!("{other}"),
            };
            Ok(Output {
                code: Some(0),
                stdout: stdout.into(),
                stderr: Vec::new(),
            })
        }
        async fn put(&self, _: &[u8], _: &Path, _: u32, _: bool) -> Result<(), ExecError> {
            unreachable!()
        }
        async fn get(&self, _: &Path, _: bool) -> Result<Vec<u8>, ExecError> {
            Ok(self.sent.clone())
        }

        async fn get_file(&self, src: &Path, dst: &Path, sudo: bool) -> Result<(), ExecError> {
            let data = self.get(src, sudo).await?;
            let mut file = kiti_exec::create_private(dst).unwrap();
            std::io::Write::write_all(&mut file, &data).unwrap();
            if self.hangs {
                std::future::pending::<()>().await;
            }
            Ok(())
        }
    }

    fn sha(data: &[u8]) -> String {
        Digest::compute(Algorithm::Sha256, data).hex().to_owned()
    }

    /// A database of `pages` × 512 bytes with its hash, as etcd saves it.
    fn saved(pages: usize) -> Vec<u8> {
        let mut data = vec![7u8; pages * 512];
        let hex = sha(&data);
        data.extend((0..32).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()));
        data
    }

    fn remote(file: &[u8], sent: &[u8]) -> Remote {
        let (file, sent) = (file.to_vec(), sent.to_vec());
        let free = 1 << 30;
        Remote::new(
            "cp-1",
            Arc::new(Node {
                hangs: false,
                file,
                sent,
                free,
            }),
        )
    }

    fn info() -> SnapshotInfo {
        SnapshotInfo {
            cluster: "k".into(),
            provider: "kubeadm".into(),
            version: "v1.35.12".into(),
            node: "cp-1".into(),
            ca: "ca".into(),
            taken_at: 1,
            size: 0,
            sha256: String::new(),
            revision: None,
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    #[tokio::test]
    async fn a_verified_copy_is_private() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::new(d.path());
        let dst = destination(&ws, "k", None).unwrap();
        let data = saved(5000);
        let r = fetch(&remote(&data, &data), "/s", &dst, info())
            .await
            .unwrap();
        assert_eq!((r.info.size, &r.info.sha256), (2_560_032, &sha(&data)));
        assert_eq!(sha(&std::fs::read(&dst).unwrap()), sha(&data));
        let dir = dst.parent().unwrap();
        assert_eq!(names(dir).len(), 2, "{:?}", names(dir));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(dir), 0o700);
            assert_eq!(mode(&dst), 0o600);
            assert_eq!(mode(&suffixed(&dst, ".json")), 0o600);
        }
        let missing = destination(&ws, "k", Some(&d.path().join("missing/x.db")));
        assert!(matches!(missing, Err(SnapshotError::Io { .. })));
        assert!(destination(&ws, "k", Some(Path::new("x.db"))).is_ok());
        // Never overwritten.
        let again = destination(&ws, "k", Some(&dst));
        assert!(matches!(again, Err(SnapshotError::Exists(_))));
    }

    #[tokio::test]
    async fn a_copy_that_is_not_intact_is_not_kept() {
        let d = tempfile::tempdir().unwrap();
        let dst = d.path().join("s.db");
        let data = saved(4);
        let mut flipped = data.clone();
        flipped[100] ^= 1;
        let cut = &data[..512 + 32];
        for (file, sent) in [
            // Truncated or changed on the way.
            (&data[..], &data[..1000]),
            (&data, b""),
            (&data, &flipped),
            // Already wrong on the node.
            (&flipped, &flipped),
            (cut, cut),
            (b"", b""),
        ] {
            let e = fetch(&remote(file, sent), "/s", &dst, info())
                .await
                .unwrap_err();
            assert!(matches!(e, SnapshotError::Transfer { .. }), "{e}");
            assert!(names(d.path()).is_empty(), "{:?}", names(d.path()));
        }
    }

    #[tokio::test]
    async fn an_interrupted_copy_is_not_kept() {
        let d = tempfile::tempdir().unwrap();
        let dst = d.path().join("s.db");
        let node = Node {
            hangs: true,
            file: saved(4),
            ..Node::default()
        };
        let r = Remote::new("cp-1", Arc::new(node));
        // Dropped, as by a signal.
        let copy = fetch(&r, "/s", &dst, info());
        tokio::select! {
            biased;
            _ = copy => panic!("it ended"),
            () = async { while names(d.path()).is_empty() { tokio::task::yield_now().await } } => {}
        }
        assert!(names(d.path()).is_empty(), "{:?}", names(d.path()));
    }

    #[tokio::test]
    async fn a_nodes_disk_is_not_filled() {
        let r = remote(b"", b"");
        check_space(&r, "/var/lib/etcd", 700 << 20).await.unwrap();
        let e = check_space(&r, "/var/lib/etcd", 800 << 20).await;
        assert!(matches!(
            e,
            Err(SnapshotError::Space {
                free_mib: 1024,
                need_mib: 1056,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn only_a_snapshot_of_this_cluster_is_accepted() {
        let d = tempfile::tempdir().unwrap();
        let dst = d.path().join("s.db");
        let data = saved(4);
        fetch(&remote(&data, &data), "/s", &dst, info())
            .await
            .unwrap();
        let f = SnapshotFile::open(&dst).await.unwrap();
        let check = |provider, version, ca, other| f.check(provider, version, ca, other);
        assert!(check("kubeadm", "v1.35.99", "ca", false).is_ok());
        assert!(matches!(
            check("kubeadm", "v1.35.12", "cb", false),
            Err(SnapshotError::OtherCluster { .. })
        ));
        assert!(check("kubeadm", "v1.35.12", "cb", true).is_ok());
        for (provider, version) in [("kubeadm", "v1.34.13"), ("rke2", "v1.35.12+rke2r1")] {
            assert!(matches!(
                check(provider, version, "ca", true),
                Err(SnapshotError::Version { .. })
            ));
        }
        // Without its description.
        let about = suffixed(&dst, ".json");
        let json = std::fs::read(&about).unwrap();
        std::fs::remove_file(&about).unwrap();
        let f = SnapshotFile::open(&dst).await.unwrap();
        assert!(matches!(
            f.check("kubeadm", "v1.35.12", "ca", false),
            Err(SnapshotError::UnknownOrigin(_))
        ));
        assert!(f.check("kubeadm", "v1.35.12", "ca", true).is_ok());
        // Another file's description, a cut file, some other file.
        std::fs::write(&about, json).unwrap();
        for wrong in [saved(5), data[..1024].to_vec(), b"PK zip".to_vec()] {
            std::fs::write(&dst, wrong).unwrap();
            assert!(matches!(
                SnapshotFile::open(&dst).await,
                Err(SnapshotError::Corrupt { .. })
            ));
        }
    }
}

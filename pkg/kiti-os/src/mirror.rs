// SPDX-License-Identifier: Apache-2.0
//! Building the partial archive of `spec.os.packageMirror` on the Day-0
//! host (see [`crate::apt`] for its layout).
//!
//! 1. Each suite's `InRelease` is downloaded once per snapshot (kept in
//!    `.kiti/os/apt/<snapshot>/`); the `Packages.gz` indices it lists are
//!    downloaded into the cache, verified against its SHA256 entries.
//! 2. A throwaway container of [`apt::RESOLVER_IMAGE`] (no network, no
//!    capabilities, read-only root, the workspace owner's uid) checks every
//!    `InRelease` with `gpgv` against the distribution keyring and lets apt
//!    pick the packages and their dependency closure from those indices.
//! 3. Each picked `.deb` is downloaded into the cache, verified against the
//!    SHA256 of its index entry.
//!
//! Everything is cached, so a second build (or a provision after
//! `--download-only`) needs no network.

use std::collections::BTreeSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kiti_api::v1alpha1::PackageMirror;
use kiti_artifact::{Cache, Digest, Downloader};
use kiti_container::{
    BindMount, ContainerSpec, ContainerStatus, Network, PullPolicy, Relabel, RestartPolicy,
    Runtime, RuntimePreference,
};
use kiti_core::Workspace;
use kiti_core::fs::{MODE_DIR_PRIVATE, MODE_SECRET, ensure_dir, write_atomic};
use kiti_day0::RegistryAccess;

use crate::apt::{self, PackageId};
use crate::{OsError, io};

/// Largest `InRelease` accepted.
const MAX_INRELEASE: u64 = 16 << 20;
/// How long the resolver may run.
const RESOLVE_TIMEOUT: Duration = Duration::from_mins(10);

/// A built tree, ready to serve.
#[derive(Debug)]
pub(crate) struct Built {
    /// `.kiti/os/apt/<snapshot>/tree`.
    pub tree: PathBuf,
    /// Name to serve it as (`apt-<snapshot>`).
    pub name: String,
    /// How many `.deb`s it holds.
    pub debs: usize,
}

fn err(reason: impl Into<String>) -> OsError {
    OsError::PackageMirror {
        reason: reason.into(),
    }
}

/// Build the tree for `packages` from snapshot `cfg` for this host's
/// architecture.
pub(crate) async fn build(
    ws: &Workspace,
    access: &RegistryAccess,
    cfg: &PackageMirror,
    packages: &[String],
) -> Result<Built, OsError> {
    let arch = apt::deb_arch(std::env::consts::ARCH).ok_or_else(|| {
        err(format!(
            "no Ubuntu archive snapshot for this architecture ({})",
            std::env::consts::ARCH
        ))
    })?;
    let snapshot = cfg.snapshot();
    let base = format!("{}/{snapshot}/", apt::ARCHIVE);
    let url = |rel: &str| url::Url::parse(&format!("{base}{rel}")).map_err(|e| err(e.to_string()));
    let root = ws.state_dir().join("os/apt").join(snapshot);
    let tree = root.join("tree");
    for d in [
        ws.state_dir().join("os"),
        ws.state_dir().join("os/apt"),
        root.clone(),
    ] {
        ensure_dir(&d, MODE_DIR_PRIVATE).map_err(io(&d))?;
    }
    match std::fs::remove_dir_all(&tree) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(&tree)(e)),
        _ => {}
    }
    let downloader = Downloader::new(access.downloader_options())?;
    let cache = Cache::new(ws.cache_dir());

    // 1. Release files and indices.
    let mut indices = Vec::new();
    for suite in apt::SUITES {
        let kept = root.join(format!("InRelease-{suite}"));
        if !kept.exists() {
            let body = downloader
                .fetch_signed(&url(&format!("dists/{suite}/InRelease"))?, MAX_INRELEASE)
                .await?;
            write_atomic(&kept, &body, MODE_SECRET).map_err(io(&kept))?;
        }
        let text = std::fs::read_to_string(&kept).map_err(io(&kept))?;
        let release = apt::clearsigned_body(&text)
            .and_then(|b| apt::parse_release(&b))
            .map_err(|e| err(format!("{suite} InRelease: {e}")))?;
        if release.suite != suite || release.codename != apt::RELEASE {
            return Err(err(format!(
                "{suite} InRelease is for `{}` ({})",
                release.suite, release.codename
            )));
        }
        let dists = tree.join("dists").join(suite);
        place(&kept, &dists.join("InRelease"))?;
        for rel in apt::index_paths(arch) {
            let listed = release
                .sha256
                .get(&rel)
                .ok_or_else(|| err(format!("{suite} InRelease does not list {rel}")))?;
            let digest: Digest = format!("sha256:{}", listed.sha256).parse()?;
            let cached = cache
                .get_or_fetch(&downloader, &url(&format!("dists/{suite}/{rel}"))?, &digest)
                .await?;
            place(&cached, &dists.join(&rel))?;
            let dir = Path::new(&rel).parent().expect("component/binary-arch");
            let by_hash = dists.join(dir).join("by-hash/SHA256").join(&listed.sha256);
            place(&cached, &by_hash)?;
            indices.push(cached);
        }
    }

    // 2. Signature check and dependency closure, by the distribution's apt.
    let picked = resolve(ws, access, &tree, arch, packages).await?;

    // 3. The packages.
    let wanted = picked.clone();
    let entries = tokio::task::spawn_blocking(move || -> Result<Vec<apt::Entry>, OsError> {
        let mut out: Vec<apt::Entry> = Vec::new();
        for path in &indices {
            let mut text = String::new();
            flate2::read::GzDecoder::new(std::fs::File::open(path).map_err(io(path))?)
                .read_to_string(&mut text)
                .map_err(io(path))?;
            for e in apt::select_packages(&text, &wanted) {
                if !out.iter().any(|x| x.id == e.id) {
                    out.push(e);
                }
            }
        }
        Ok(out)
    })
    .await
    .expect("index task")?;
    let missing: Vec<String> = picked
        .iter()
        .filter(|id| !entries.iter().any(|e| &e.id == *id))
        .map(|(n, v, _)| format!("{n}={v}"))
        .collect();
    if !missing.is_empty() {
        return Err(err(format!("not in the indices: {}", missing.join(", "))));
    }
    for e in &entries {
        if !apt::valid_pool_path(&e.filename) {
            return Err(err(format!("unexpected archive path `{}`", e.filename)));
        }
        let digest: Digest = format!("sha256:{}", e.sha256).parse()?;
        let cached = cache
            .get_or_fetch(&downloader, &url(&e.filename)?, &digest)
            .await?;
        place(&cached, &tree.join(&e.filename))?;
    }
    tracing::info!(snapshot, debs = entries.len(), "package mirror built");
    Ok(Built {
        tree,
        name: format!("apt-{snapshot}"),
        debs: entries.len(),
    })
}

/// Run the resolver container over `tree`; the packages apt picked.
async fn resolve(
    ws: &Workspace,
    access: &RegistryAccess,
    tree: &Path,
    arch: &str,
    packages: &[String],
) -> Result<BTreeSet<PackageId>, OsError> {
    if let Some(p) = packages
        .iter()
        .find(|p| !kiti_api::v1alpha1::valid_package_spec(p))
    {
        return Err(err(format!("`{p}` is not a package name")));
    }
    let work = tree.with_file_name("work");
    match std::fs::remove_dir_all(&work) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(&work)(e)),
        _ => {}
    }
    ensure_dir(&work, MODE_DIR_PRIVATE).map_err(io(&work))?;

    let runtime = Runtime::connect(RuntimePreference::Docker).await?;
    kiti_day0::ensure_host_image(ws, runtime.kind(), access, apt::RESOLVER_IMAGE).await?;
    runtime
        .ensure_image(apt::RESOLVER_IMAGE, PullPolicy::IfNotPresent, None)
        .await?;
    let name = format!("kiti-apt-resolve-{}", ws.id());
    let mut cmd = vec![
        "-c".to_owned(),
        apt::resolver_script(),
        "resolve".to_owned(),
        arch.to_owned(),
    ];
    cmd.extend(packages.iter().cloned());
    let spec = ContainerSpec::new(&name, apt::RESOLVER_IMAGE, ws.id())
        .entrypoint(["sh"])
        .cmd(cmd)
        .user(owner(&ws.state_dir())?)
        .env("HOME", "/tmp")
        .tmpfs_with("/tmp", "rw,nosuid,nodev,size=16m,mode=1777")
        .network_mode(Network::None)
        .restart(RestartPolicy::No)
        .bind(BindMount::new(tree, "/mirror").relabel(Relabel::Shared))
        .bind(
            BindMount::new(&work, "/work")
                .read_write()
                .relabel(Relabel::Shared),
        );
    runtime.remove(&name, true).await?;
    tracing::info!(packages = ?packages, "resolving packages");
    runtime.ensure_running(&spec).await?;
    let start = std::time::Instant::now();
    let status = loop {
        let s = runtime.inspect_state(&name).await?;
        if matches!(s.status, ContainerStatus::Exited | ContainerStatus::Dead) {
            break s;
        }
        if start.elapsed() > RESOLVE_TIMEOUT {
            break s;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    let logs = runtime.logs_tail(&name, 15).await.unwrap_or_default();
    runtime.remove(&name, true).await?;
    let out = std::fs::read_to_string(work.join("inst.txt")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&work);
    if status.exit_code != Some(0) {
        return Err(err(format!(
            "the signature check or apt failed ({status}): {}",
            logs.trim()
        )));
    }
    apt::parse_simulation(&out).map_err(err)
}

/// Hard-link (or copy) `src` to `dst`, creating private parent directories.
fn place(src: &Path, dst: &Path) -> Result<(), OsError> {
    let parent = dst.parent().expect("inside the tree");
    std::fs::create_dir_all(parent).map_err(io(parent))?;
    let _ = std::fs::remove_file(dst);
    if std::fs::hard_link(src, dst).is_err() {
        std::fs::copy(src, dst).map_err(io(dst))?;
    }
    Ok(())
}

/// `uid:gid` owning the workspace state: the resolver runs as it.
fn owner(dir: &Path) -> Result<String, OsError> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(dir).map_err(io(dir))?;
    Ok(format!("{}:{}", m.uid(), m.gid()))
}

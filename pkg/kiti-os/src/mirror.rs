// SPDX-License-Identifier: Apache-2.0
//! Building the partial archive of `spec.os.packageMirror` on the Day-0
//! host (see [`crate::apt`] for its layout).
//!
//! 1. Each suite's `InRelease` is downloaded once per snapshot, and kept in
//!    `.kiti/os/apt/<snapshot>/` once step 2 has checked it; the
//!    `Packages.gz` indices it lists are downloaded into the cache, verified
//!    against its SHA256 entries.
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
        let kept = kept_release(&root, suite);
        let dists = tree.join("dists").join(suite);
        let in_release = url(&format!("dists/{suite}/InRelease"))?;
        let release = place_release(&kept, suite, &dists.join("InRelease"), async || {
            Ok(downloader.fetch_signed(&in_release, MAX_INRELEASE).await?)
        })
        .await?;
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
    for suite in apt::SUITES {
        let kept = kept_release(&root, suite);
        if !kept.exists() {
            let checked = tree.join("dists").join(suite).join("InRelease");
            let body = std::fs::read(&checked).map_err(io(&checked))?;
            write_atomic(&kept, &body, MODE_SECRET).map_err(io(&kept))?;
        }
    }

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

/// Where the checked `InRelease` of `suite` is kept.
fn kept_release(root: &Path, suite: &str) -> PathBuf {
    root.join(format!("InRelease-{suite}"))
}

/// Put the `InRelease` of `suite` at `dst`: the `kept` one, else a fetched
/// one. A kept file that is not an `InRelease` (a proxy's login page, say)
/// is dropped. A fetched one is not kept here: its signature is unchecked.
async fn place_release(
    kept: &Path,
    suite: &str,
    dst: &Path,
    fetch: impl AsyncFnOnce() -> Result<Vec<u8>, OsError>,
) -> Result<apt::Release, OsError> {
    match std::fs::read(kept) {
        Ok(data) => match parse_release(&data, suite) {
            Ok(release) => {
                place(kept, dst)?;
                return Ok(release);
            }
            Err(e) => {
                tracing::warn!(path = %kept.display(), error = %e, "unusable release file; downloading it again");
                std::fs::remove_file(kept).map_err(io(kept))?;
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io(kept)(e)),
    }
    let body = fetch().await?;
    let release = parse_release(&body, suite)?;
    let parent = dst.parent().expect("inside the tree");
    std::fs::create_dir_all(parent).map_err(io(parent))?;
    write_atomic(dst, &body, MODE_SECRET).map_err(io(dst))?;
    Ok(release)
}

/// Read an `InRelease`, which must be the one of `suite`. The signature is
/// not checked here.
fn parse_release(data: &[u8], suite: &str) -> Result<apt::Release, OsError> {
    let release = std::str::from_utf8(data)
        .map_err(|e| e.to_string())
        .and_then(apt::clearsigned_body)
        .and_then(|b| apt::parse_release(&b))
        .map_err(|e| err(format!("{suite} InRelease: {e}")))?;
    if release.suite != suite || release.codename != apt::RELEASE {
        return Err(err(format!(
            "{suite} InRelease is for `{}` ({})",
            release.suite, release.codename
        )));
    }
    Ok(release)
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
    if let Some(suite) = status.exit_code.and_then(apt::badly_signed) {
        // Download it again next time.
        let kept = kept_release(tree.parent().expect("below the snapshot"), suite);
        match std::fs::remove_file(&kept) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(&kept)(e)),
            _ => {}
        }
        return Err(err(format!(
            "{suite} InRelease is not signed by the Ubuntu archive: {}",
            logs.trim()
        )));
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &[u8] = b"<html>Please log in to the proxy</html>";

    fn in_release(suite: &str, note: &str) -> Vec<u8> {
        format!(
            "-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA512\n\nSuite: {suite}\nCodename: noble\n\
             Label: {note}\n-----BEGIN PGP SIGNATURE-----\n\nAAAA\n-----END PGP SIGNATURE-----\n"
        )
        .into_bytes()
    }

    #[tokio::test]
    async fn an_unusable_release_file_is_not_kept() {
        let d = tempfile::tempdir().unwrap();
        let kept = d.path().join("InRelease-noble");
        let dst = d.path().join("tree/dists/noble/InRelease");
        for bad in [PAGE.to_vec(), in_release("jammy", "x"), vec![0xff, 0xfe]] {
            let r = place_release(&kept, "noble", &dst, async || Ok(bad)).await;
            assert!(r.is_err());
            assert!(!kept.exists(), "an unusable InRelease was kept");
        }
        // Well-formed, but its signature is only checked later.
        let good = in_release("noble", "first");
        place_release(&kept, "noble", &dst, async || Ok(good.clone()))
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), good);
        assert!(!kept.exists(), "kept before the signature check");
    }

    #[tokio::test]
    async fn a_kept_release_file_pins_the_mirror_unless_unusable() {
        let d = tempfile::tempdir().unwrap();
        let kept = d.path().join("InRelease-noble");
        let dst = d.path().join("tree/dists/noble/InRelease");
        let first = in_release("noble", "first");
        std::fs::write(&kept, &first).unwrap();
        place_release(&kept, "noble", &dst, async || {
            panic!("fetched although a good file is kept")
        })
        .await
        .unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), first);

        std::fs::write(&kept, PAGE).unwrap();
        let second = in_release("noble", "second");
        place_release(&kept, "noble", &dst, async || Ok(second.clone()))
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), second);
    }

    /// Exit code of the resolver script with `gpgv` as its signature
    /// checker, a keyring if `keyring`, and the release files of `suites`.
    fn check_signatures(gpgv: Option<&str>, keyring: bool, suites: &[&str]) -> i64 {
        use std::os::unix::fs::PermissionsExt as _;
        let d = tempfile::tempdir().unwrap();
        let root = d.path().to_str().unwrap();
        if let Some(body) = gpgv {
            let bin = d.path().join("gpgv");
            std::fs::write(&bin, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        if keyring {
            std::fs::write(d.path().join("keyring"), "").unwrap();
        }
        for suite in suites {
            let dir = d.path().join("dists").join(suite);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("InRelease"), "").unwrap();
        }
        let script = apt::resolver_script()
            .replace(apt::KEYRING, &format!("{root}/keyring"))
            .replace("/mirror/", &format!("{root}/"));
        let status = std::process::Command::new("/bin/sh")
            .args(["-c", &script, "resolve", "amd64"])
            .env("PATH", d.path())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        i64::from(status.code().unwrap())
    }

    #[test]
    fn a_bad_signature_names_its_suite() {
        let refuse = |suite: &str, how: &str| format!("case $3 in */{suite}/*) {how};; esac");
        for suite in apt::SUITES {
            for code in ["exit 1", "exit 2"] {
                let code = check_signatures(Some(&refuse(suite, code)), true, &apt::SUITES);
                assert_eq!(apt::badly_signed(code), Some(suite));
            }
        }
        for code in [0, 1, 100, 127, 137] {
            assert_eq!(apt::badly_signed(code), None);
        }
    }

    #[test]
    fn a_check_that_could_not_run_blames_no_suite() {
        let ok = Some("exit 0");
        for (what, code) in [
            (
                "killed",
                check_signatures(Some("kill -9 $$"), true, &apt::SUITES),
            ),
            (
                "exit 71",
                check_signatures(Some("exit 71"), true, &apt::SUITES),
            ),
            ("no gpgv", check_signatures(None, true, &apt::SUITES)),
            ("no keyring", check_signatures(ok, false, &apt::SUITES)),
            ("no file", check_signatures(ok, true, &apt::SUITES[..1])),
        ] {
            assert_ne!(code, 0, "{what}");
            assert_eq!(apt::badly_signed(code), None, "{what}: exit code {code}");
        }
        // The checks themselves pass a good mirror on to apt (absent here).
        assert_eq!(check_signatures(ok, true, &apt::SUITES), 127);
    }
}

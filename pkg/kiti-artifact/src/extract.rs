// SPDX-License-Identifier: Apache-2.0
//! Safe extraction of `.tar` and gzip-compressed tar archives.
//!
//! Archives are treated as untrusted. Extraction is synchronous
//! ([`extract_tar`], [`extract_tar_reader`]); async callers use
//! [`extract_tar_async`], which runs it on the blocking thread pool.
//!
//! Rules enforced for every entry:
//! - absolute paths and `..` components are refused;
//! - nothing is ever written *through* a symlink: every parent directory of
//!   an entry must be a real directory, and an existing file or symlink at
//!   the entry's path is unlinked before a new file is created with
//!   `O_CREAT | O_EXCL` (so stale bytes and link-following are impossible);
//! - symlinks and hardlinks are refused unless [`ExtractOptions::allow_links`]
//!   is set; then hardlinks must name a regular file already extracted and
//!   symlinks must be relative and resolve inside the destination (checked
//!   lexically when created and again on disk after extraction);
//! - device nodes, FIFOs and sparse files are refused;
//! - setuid, setgid and sticky bits are dropped; directories always keep
//!   owner `rwx` so extraction can continue inside them;
//! - entry count and total unpacked bytes are limited (decompression bombs).
//!
//! The checks assume no other process modifies the destination while it is
//! being extracted. On error, entries extracted so far are left in place;
//! callers should extract into a fresh directory and discard it on failure.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Component, Path, PathBuf};

use crate::{ArtifactError, Result};

/// Limits and policy for archive extraction.
#[derive(Clone, Debug)]
pub struct ExtractOptions {
    /// Allow symlink and hardlink entries that stay inside the destination.
    pub allow_links: bool,
    /// Drop this many leading path components from every entry (like
    /// `tar --strip-components`). Entries left empty are skipped.
    pub strip_components: usize,
    /// Maximum sum of regular file sizes.
    pub max_total_bytes: u64,
    /// Maximum number of entries (all types, including skipped ones).
    pub max_entries: u64,
}

impl Default for ExtractOptions {
    fn default() -> Self {
        Self {
            allow_links: false,
            strip_components: 0,
            max_total_bytes: 16 * 1024 * 1024 * 1024,
            max_entries: 100_000,
        }
    }
}

/// Extract the archive at `archive` into `dest` (created if missing).
///
/// Gzip compression is detected from the magic bytes, not the file name.
/// Returns the paths created, in archive order.
pub fn extract_tar(archive: &Path, dest: &Path, opts: &ExtractOptions) -> Result<Vec<PathBuf>> {
    let file = File::open(archive).map_err(|e| ArtifactError::io(archive, e))?;
    extract_tar_reader(file, dest, opts)
}

/// Extract a tar stream (optionally gzip-compressed) into `dest`.
pub fn extract_tar_reader<R: Read>(
    reader: R,
    dest: &Path,
    opts: &ExtractOptions,
) -> Result<Vec<PathBuf>> {
    let mut buf = BufReader::with_capacity(64 * 1024, reader);
    let gzip = buf
        .fill_buf()
        .map_err(ArtifactError::Archive)?
        .starts_with(&[0x1f, 0x8b]);
    fs::create_dir_all(dest).map_err(|e| ArtifactError::io(dest, e))?;
    if gzip {
        unpack(
            tar::Archive::new(flate2::bufread::MultiGzDecoder::new(buf)),
            dest,
            opts,
        )
    } else {
        unpack(tar::Archive::new(buf), dest, opts)
    }
}

/// [`extract_tar`] on the blocking thread pool, for async callers.
pub async fn extract_tar_async(
    archive: PathBuf,
    dest: PathBuf,
    opts: ExtractOptions,
) -> Result<Vec<PathBuf>> {
    tokio::task::spawn_blocking(move || extract_tar(&archive, &dest, &opts))
        .await
        .map_err(ArtifactError::Task)?
}

fn unpack<R: Read>(
    mut archive: tar::Archive<R>,
    dest: &Path,
    opts: &ExtractOptions,
) -> Result<Vec<PathBuf>> {
    let mut extracted = Vec::new();
    let mut symlinks = Vec::new();
    let mut count: u64 = 0;
    let mut total: u64 = 0;

    for entry in archive.entries().map_err(ArtifactError::Archive)? {
        let mut entry = entry.map_err(ArtifactError::Archive)?;
        count += 1;
        if count > opts.max_entries {
            let limit = opts.max_entries;
            return Err(ArtifactError::ArchiveLimit {
                what: "entry count",
                limit,
            });
        }
        let kind = entry.header().entry_type();
        if kind.is_pax_global_extensions() {
            continue;
        }
        let raw = entry.path().map_err(ArtifactError::Archive)?.into_owned();
        let refuse = |reason| ArtifactError::UnsafeEntry {
            entry: show(&raw),
            reason,
        };
        let Some(rel) = sanitize(&raw, opts.strip_components).map_err(refuse)? else {
            continue;
        };
        let target = dest.join(&rel);
        check_parents(dest, &rel).map_err(|e| e.into_error(&raw))?;
        let mode = entry.header().mode().unwrap_or(0o644) & 0o777;

        if kind.is_dir() {
            make_dir(&target, mode).map_err(|e| e.into_error(&raw))?;
        } else if kind.is_file() || kind.is_contiguous() {
            let size = entry.size();
            total = total.saturating_add(size);
            if total > opts.max_total_bytes {
                return Err(ArtifactError::ArchiveLimit {
                    what: "total unpacked bytes",
                    limit: opts.max_total_bytes,
                });
            }
            write_file(&mut entry, &target, mode).map_err(|e| e.into_error(&raw))?;
        } else if kind.is_symlink() || kind.is_hard_link() {
            if !opts.allow_links {
                return Err(refuse("links are not allowed"));
            }
            let link = entry
                .link_name()
                .map_err(ArtifactError::Archive)?
                .ok_or_else(|| refuse("link without a target"))?
                .into_owned();
            if kind.is_symlink() {
                make_symlink(dest, &rel, &link).map_err(|e| e.into_error(&raw))?;
                symlinks.push((raw.clone(), target.clone()));
            } else {
                let src = sanitize(&link, opts.strip_components)
                    .map_err(refuse)?
                    .ok_or_else(|| refuse("hardlink target is empty"))?;
                make_hardlink(dest, &src, &target).map_err(|e| e.into_error(&raw))?;
            }
        } else if kind.is_character_special() || kind.is_block_special() || kind.is_fifo() {
            return Err(refuse("device and FIFO entries are not allowed"));
        } else {
            return Err(refuse("unsupported entry type"));
        }
        extracted.push(target);
    }

    verify_symlinks(dest, &symlinks)?;
    Ok(extracted)
}

/// Failure while placing one entry; converted to an error naming it.
#[derive(Debug)]
enum EntryError {
    Unsafe(&'static str),
    Io(PathBuf, io::Error),
}

impl EntryError {
    fn into_error(self, raw: &Path) -> ArtifactError {
        match self {
            Self::Unsafe(reason) => ArtifactError::UnsafeEntry {
                entry: show(raw),
                reason,
            },
            Self::Io(path, source) => ArtifactError::Io { path, source },
        }
    }
}

type EntryResult<T = ()> = std::result::Result<T, EntryError>;

fn io_err(path: &Path) -> impl FnOnce(io::Error) -> EntryError + '_ {
    move |e| EntryError::Io(path.to_path_buf(), e)
}

fn show(p: &Path) -> String {
    p.display().to_string().chars().take(256).collect()
}

/// Normalize an archive path to a relative path inside the destination.
/// `Ok(None)` means the entry is empty after stripping and is skipped.
fn sanitize(p: &Path, strip: usize) -> std::result::Result<Option<PathBuf>, &'static str> {
    let mut out = PathBuf::new();
    let mut skipped = 0;
    for c in p.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => return Err("absolute path"),
            Component::ParentDir => return Err("path contains `..`"),
            Component::CurDir => {}
            Component::Normal(_) if skipped < strip => skipped += 1,
            Component::Normal(n) => out.push(n),
        }
    }
    Ok((!out.as_os_str().is_empty()).then_some(out))
}

/// Every existing parent of `dest/rel` must be a real directory.
fn check_parents(dest: &Path, rel: &Path) -> EntryResult {
    let Some(parent) = rel.parent() else {
        return Ok(());
    };
    let mut cur = dest.to_path_buf();
    for c in parent.components() {
        cur.push(c);
        match fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(EntryError::Unsafe("path traverses a symlink"));
            }
            Ok(m) if !m.is_dir() => return Err(EntryError::Unsafe("parent is not a directory")),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(EntryError::Io(cur, e)),
        }
    }
    Ok(())
}

fn make_parent(target: &Path) -> EntryResult {
    match target.parent() {
        Some(p) => fs::create_dir_all(p).map_err(io_err(p)),
        None => Ok(()),
    }
}

/// Remove a non-directory at `target` so a fresh entry can be created.
fn clear_leaf(target: &Path) -> EntryResult {
    match fs::symlink_metadata(target) {
        Ok(m) if m.is_dir() => Err(EntryError::Unsafe("entry would replace a directory")),
        Ok(_) => fs::remove_file(target).map_err(io_err(target)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(EntryError::Io(target.to_path_buf(), e)),
    }
}

fn make_dir(target: &Path, mode: u32) -> EntryResult {
    match fs::symlink_metadata(target) {
        Ok(m) if m.file_type().is_symlink() => {
            return Err(EntryError::Unsafe("directory entry is an existing symlink"));
        }
        Ok(m) if !m.is_dir() => {
            return Err(EntryError::Unsafe("directory entry is an existing file"));
        }
        _ => {}
    }
    fs::create_dir_all(target).map_err(io_err(target))?;
    set_mode(target, mode | 0o700).map_err(io_err(target))
}

fn write_file(entry: &mut impl Read, target: &Path, mode: u32) -> EntryResult {
    make_parent(target)?;
    clear_leaf(target)?;
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(target).map_err(io_err(target))?;
    io::copy(entry, &mut file).map_err(io_err(target))?;
    drop(file);
    set_mode(target, mode).map_err(io_err(target))
}

#[cfg(unix)]
fn make_symlink(dest: &Path, rel: &Path, link: &Path) -> EntryResult {
    // Resolve lexically from the link's directory; refuse anything that
    // leaves `dest` or passes through an existing symlink.
    let mut stack: Vec<&std::ffi::OsStr> = Vec::new();
    if let Some(parent) = rel.parent() {
        stack.extend(parent.components().map(Component::as_os_str));
    }
    for c in link.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => {
                return Err(EntryError::Unsafe("absolute symlink target"));
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if stack.pop().is_none() {
                    return Err(EntryError::Unsafe("symlink target escapes the destination"));
                }
            }
            Component::Normal(n) => {
                stack.push(n);
                let probe: PathBuf = stack.iter().collect();
                if fs::symlink_metadata(dest.join(probe)).is_ok_and(|m| m.file_type().is_symlink())
                {
                    return Err(EntryError::Unsafe("symlink target traverses a symlink"));
                }
            }
        }
    }
    let target = dest.join(rel);
    make_parent(&target)?;
    clear_leaf(&target)?;
    std::os::unix::fs::symlink(link, &target).map_err(io_err(&target))
}

#[cfg(not(unix))]
fn make_symlink(_dest: &Path, _rel: &Path, _link: &Path) -> EntryResult {
    Err(EntryError::Unsafe(
        "symlinks are not supported on this platform",
    ))
}

fn make_hardlink(dest: &Path, src_rel: &Path, target: &Path) -> EntryResult {
    check_parents(dest, src_rel)?;
    let src = dest.join(src_rel);
    match fs::symlink_metadata(&src) {
        Ok(m) if m.is_file() => {}
        Ok(_) => return Err(EntryError::Unsafe("hardlink target is not a regular file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(EntryError::Unsafe("hardlink target was not extracted"));
        }
        Err(e) => return Err(EntryError::Io(src, e)),
    }
    make_parent(target)?;
    clear_leaf(target)?;
    fs::hard_link(&src, target).map_err(io_err(target))
}

/// After extraction, resolve every created symlink on disk; dangling links
/// are accepted (their lexical target is inside `dest`), links resolving
/// outside `dest` are removed and reported.
fn verify_symlinks(dest: &Path, links: &[(PathBuf, PathBuf)]) -> Result<()> {
    if links.is_empty() {
        return Ok(());
    }
    let root = fs::canonicalize(dest).map_err(|e| ArtifactError::io(dest, e))?;
    for (raw, path) in links {
        match fs::canonicalize(path) {
            Ok(resolved) if !resolved.starts_with(&root) => {
                let _ = fs::remove_file(path);
                return Err(ArtifactError::UnsafeEntry {
                    entry: show(raw),
                    reason: "symlink resolves outside the destination",
                });
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_rules() {
        assert_eq!(
            sanitize(Path::new("./a/b"), 0).unwrap(),
            Some(PathBuf::from("a/b"))
        );
        assert_eq!(
            sanitize(Path::new("a/b/c"), 1).unwrap(),
            Some(PathBuf::from("b/c"))
        );
        assert_eq!(sanitize(Path::new("a/"), 1).unwrap(), None);
        assert!(sanitize(Path::new("/etc/passwd"), 0).is_err());
        assert!(sanitize(Path::new("a/../../x"), 0).is_err());
    }
}

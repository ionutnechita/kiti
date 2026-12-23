// SPDX-License-Identifier: Apache-2.0
//! Filesystem helpers with safe defaults.
//!
//! - [`write_atomic`] never exposes a partially written file and sets the
//!   mode *before* the content is visible (no chmod race).
//! - [`ensure_dir`] creates directories with an explicit mode.

use std::io::Write;
use std::path::Path;

/// Mode for files holding keys or other secrets.
pub const MODE_SECRET: u32 = 0o600;
/// Mode for non-secret generated files.
pub const MODE_PUBLIC: u32 = 0o644;
/// Mode for directories holding secrets.
pub const MODE_DIR_PRIVATE: u32 = 0o700;

/// Write `data` to `path` atomically with permissions `mode`.
///
/// The data goes to a temporary file in the same directory, is fsynced,
/// then renamed over `path`. The parent directory must exist.
pub fn write_atomic(path: &Path, data: &[u8], mode: u32) -> std::io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::Builder::new()
        .prefix(".kiti-tmp-")
        .permissions(permissions(mode))
        .tempfile_in(dir)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Create `path` and missing parents. A newly created leaf directory gets
/// `mode`; an existing one is tightened to `mode` if it is a directory.
pub fn ensure_dir(path: &Path, mode: u32) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    std::fs::set_permissions(path, permissions(mode))
}

#[cfg(unix)]
fn permissions(mode: u32) -> std::fs::Permissions {
    use std::os::unix::fs::PermissionsExt;
    std::fs::Permissions::from_mode(mode)
}

#[cfg(not(unix))]
fn permissions(_mode: u32) -> std::fs::Permissions {
    // Best effort on non-Unix: no mode bits.
    std::fs::metadata(".")
        .map(|m| m.permissions())
        .expect("cwd metadata")
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn atomic_write_sets_mode_and_replaces() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("key");
        write_atomic(&p, b"one", MODE_SECRET).unwrap();
        write_atomic(&p, b"two", MODE_SECRET).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let leftovers = std::fs::read_dir(d.path()).unwrap().count();
        assert_eq!(leftovers, 1, "temporary files must not remain");
    }

    #[test]
    fn ensure_dir_applies_mode() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a/b");
        ensure_dir(&p, MODE_DIR_PRIVATE).unwrap();
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}

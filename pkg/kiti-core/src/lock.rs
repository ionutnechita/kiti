// SPDX-License-Identifier: Apache-2.0
//! One command at a time changes a workspace.

use std::fs::{File, TryLockError};
use std::path::PathBuf;

use crate::Workspace;

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
#[error("another kiti command is changing the workspace {}", .0.display())]
#[diagnostic(
    code(kiti::core::workspace_busy),
    help("wait until it ends; `kiti status` and the other commands that only read still work")
)]
pub struct WorkspaceBusy(PathBuf);

/// Held by a command that changes a workspace, or what the workspace
/// describes, until it is dropped or the process ends (also by `kill -9`).
#[derive(Debug)]
pub struct WorkspaceLock {
    _dir: Option<File>,
}

impl WorkspaceLock {
    /// Lock the workspace's directory itself: that leaves no file behind,
    /// and works before `init` and during a purge. Where it cannot be
    /// locked (no such directory, a file system without locks) the command
    /// goes on without.
    pub fn acquire(ws: &Workspace) -> Result<Self, WorkspaceBusy> {
        let locked = File::open(ws.root()).map(|dir| (dir.try_lock(), dir));
        let why = match locked {
            Ok((Ok(()), dir)) => return Ok(Self { _dir: Some(dir) }),
            Ok((Err(TryLockError::WouldBlock), _)) => {
                return Err(WorkspaceBusy(ws.root().to_owned()));
            }
            Ok((Err(TryLockError::Error(e)), _)) | Err(e) => e,
        };
        tracing::debug!(workspace = %ws.root().display(), "not locked: {why}");
        Ok(Self { _dir: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_at_a_time() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::new(d.path());
        let first = WorkspaceLock::acquire(&ws).unwrap();
        let busy = WorkspaceLock::acquire(&ws).unwrap_err().to_string();
        assert!(busy.contains(&d.path().display().to_string()), "{busy}");
        let other = tempfile::tempdir().unwrap();
        WorkspaceLock::acquire(&Workspace::new(other.path())).unwrap();
        drop(first);
        WorkspaceLock::acquire(&ws).unwrap();
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
        // The command itself says what is wrong with such a path.
        WorkspaceLock::acquire(&Workspace::new(d.path().join("missing"))).unwrap();
    }
}

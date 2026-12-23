// SPDX-License-Identifier: Apache-2.0
//! Workspace layout. Every path kiti reads or writes at runtime is derived
//! from a [`Workspace`] passed explicitly; there is no global current
//! directory assumption.

use std::path::{Path, PathBuf};

/// Name of the state directory created inside a workspace root.
pub const STATE_DIR: &str = ".kiti";

/// A kiti workspace: the directory holding a kit and its runtime state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace {
    root: PathBuf,
}

impl Workspace {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Short stable identifier of this workspace (12 hex chars derived from
    /// its absolute path). Labels resources kiti creates on the host so two
    /// workspaces never touch each other's containers.
    pub fn id(&self) -> String {
        let abs = std::fs::canonicalize(&self.root).unwrap_or_else(|_| self.root.clone());
        // FNV-1a 64: tiny, deterministic, good enough for a namespace label.
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in abs.as_os_str().as_encoded_bytes() {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        format!("{:012x}", h >> 16)
    }

    /// `<root>/.kiti` — everything kiti generates lives below this.
    pub fn state_dir(&self) -> PathBuf {
        self.root.join(STATE_DIR)
    }

    /// Generated PKI material (CA, leaf certificates, keys).
    pub fn pki_dir(&self) -> PathBuf {
        self.state_dir().join("pki")
    }

    /// Downloaded artifacts, keyed by digest.
    pub fn cache_dir(&self) -> PathBuf {
        self.state_dir().join("cache")
    }

    /// Persisted workflow state (non-confidential only).
    pub fn run_dir(&self) -> PathBuf {
        self.state_dir().join("run")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.state_dir().join("logs")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_is_stable_and_distinct() {
        let a = Workspace::new("/w/a");
        assert_eq!(a.id(), Workspace::new("/w/a").id());
        assert_ne!(a.id(), Workspace::new("/w/b").id());
        assert_eq!(a.id().len(), 12);
    }

    #[test]
    fn layout_is_below_state_dir() {
        let ws = Workspace::new("/w");
        assert_eq!(ws.state_dir(), Path::new("/w/.kiti"));
        for p in [ws.pki_dir(), ws.cache_dir(), ws.run_dir(), ws.logs_dir()] {
            assert!(p.starts_with(ws.state_dir()), "{}", p.display());
        }
    }
}

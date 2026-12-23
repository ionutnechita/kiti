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
    fn layout_is_below_state_dir() {
        let ws = Workspace::new("/w");
        assert_eq!(ws.state_dir(), Path::new("/w/.kiti"));
        for p in [ws.pki_dir(), ws.cache_dir(), ws.run_dir(), ws.logs_dir()] {
            assert!(p.starts_with(ws.state_dir()), "{}", p.display());
        }
    }
}

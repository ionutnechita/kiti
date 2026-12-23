// SPDX-License-Identifier: Apache-2.0
//! Content-addressed artifact cache.
//!
//! Layout: `<root>/<algorithm>/<hex>`, e.g. `cache/sha256/e3b0…`. An entry
//! is only ever created by [`Downloader::fetch`], which renames a fully
//! verified temporary file into place. Concurrent fetches of the same
//! digest (from tasks or processes) each write their own temporary file;
//! the last rename wins and, since both contents are identical and
//! verified, readers always see a complete, correct file.

use std::path::{Path, PathBuf};

use url::Url;

use crate::{ArtifactError, Digest, Downloader, Result};

/// Mode for cache directories (artifacts are not secret).
const MODE_DIR_PUBLIC: u32 = 0o755;

/// A content-addressed store of verified artifacts.
#[derive(Clone, Debug)]
pub struct Cache {
    root: PathBuf,
}

impl Cache {
    /// Cache rooted at `root`, normally `Workspace::cache_dir()`.
    /// Nothing is created until the first fetch.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where the artifact with `digest` lives (whether or not it exists).
    pub fn path_for(&self, digest: &Digest) -> PathBuf {
        self.root
            .join(digest.algorithm().as_str())
            .join(digest.hex())
    }

    /// Return the cached path for `digest`, downloading it from `url`
    /// first if it is missing or corrupt. Existing entries are re-hashed
    /// before being returned.
    pub async fn get_or_fetch(
        &self,
        downloader: &Downloader,
        url: &Url,
        digest: &Digest,
    ) -> Result<PathBuf> {
        let path = self.path_for(digest);
        let dir = self.root.join(digest.algorithm().as_str());
        let mk = dir.clone();
        tokio::task::spawn_blocking(move || kiti_core::fs::ensure_dir(&mk, MODE_DIR_PUBLIC))
            .await
            .map_err(ArtifactError::Task)?
            .map_err(|e| ArtifactError::io(&dir, e))?;
        downloader.fetch(url, digest, &path).await?;
        Ok(path)
    }
}

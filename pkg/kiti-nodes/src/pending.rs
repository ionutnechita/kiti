// SPDX-License-Identifier: Apache-2.0
use std::path::Path;

use kiti_artifact::Digest;

use crate::{NodesError, Remote, system};

/// Changes to a node that take effect only when its services restart.
///
/// A marker file is on the node from before the first change until
/// [`PendingRestart::done`]. Without it, a run interrupted between the two
/// would leave files that look right to the next one, and services that
/// never read them.
#[derive(Debug)]
pub struct PendingRestart<'a> {
    remote: &'a Remote,
    marker: &'static str,
    needed: bool,
}

impl<'a> PendingRestart<'a> {
    /// Start with what an interrupted run left at `marker`.
    pub async fn load(remote: &'a Remote, marker: &'static str) -> Result<Self, NodesError> {
        Ok(Self {
            remote,
            marker,
            needed: remote.present(marker).await?,
        })
    }

    /// Whether the services must restart.
    pub fn needed(&self) -> bool {
        self.needed
    }

    /// Record that the next change needs a restart.
    pub async fn mark(&mut self) -> Result<(), NodesError> {
        if !self.needed {
            self.remote.write(self.marker, b"", 0o644).await?;
            self.needed = true;
        }
        Ok(())
    }

    /// [`Remote::write`], marked first when it changes the file.
    pub async fn write(&mut self, path: &str, data: &[u8], mode: u32) -> Result<bool, NodesError> {
        if self.remote.holds(path, data, mode).await? {
            return Ok(false);
        }
        self.mark().await?;
        self.remote.write(path, data, mode).await
    }

    /// [`Remote::upload`], marked first when it replaces the file.
    pub async fn upload(
        &mut self,
        local: &Path,
        digest: &Digest,
        path: &str,
        mode: u32,
    ) -> Result<bool, NodesError> {
        if self.remote.sha256(path).await?.as_deref() != Some(digest.hex()) {
            self.mark().await?;
        }
        self.remote.upload(local, digest, path, mode).await
    }

    /// [`system::configure_proxy`], marked first when it changes a drop-in.
    pub async fn configure_proxy(
        &mut self,
        dropin: Option<&secrecy::SecretString>,
        units: &[&str],
    ) -> Result<bool, NodesError> {
        if system::proxy_configured(self.remote, dropin, units).await? {
            return Ok(false);
        }
        self.mark().await?;
        system::configure_proxy(self.remote, dropin, units).await
    }

    /// The services restarted, or systemd accepted to do it.
    pub async fn done(self) -> Result<(), NodesError> {
        if self.needed {
            self.remote.remove(&[self.marker]).await?;
        }
        Ok(())
    }
}

// SPDX-License-Identifier: Apache-2.0
//! Idempotent operations on one node.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use kiti_artifact::{Algorithm, Digest};
use kiti_exec::{Cmd, ExecError, Output, Transport};
use serde::Serialize;

use crate::NodesError;

/// CPU architecture, as release artifacts name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Arch {
    Amd64,
    Arm64,
}

impl Arch {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Amd64 => "amd64",
            Self::Arm64 => "arm64",
        }
    }

    /// From `uname -m`.
    pub fn from_uname(m: &str) -> Option<Self> {
        match m.trim() {
            "x86_64" | "amd64" => Some(Self::Amd64),
            "aarch64" | "arm64" => Some(Self::Arm64),
            _ => None,
        }
    }
}

/// One node, reached through its transport. Every command runs with sudo
/// unless stated otherwise.
#[derive(Clone, Debug)]
pub struct Remote {
    pub name: String,
    pub transport: Arc<dyn Transport>,
}

impl Remote {
    pub fn new(name: impl Into<String>, transport: Arc<dyn Transport>) -> Self {
        Self {
            name: name.into(),
            transport,
        }
    }

    /// Run `argv` as root; a non-zero exit is an error.
    pub async fn run<I, S>(&self, argv: I) -> Result<Output, NodesError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.exec(Cmd::new(argv).sudo(true)).await
    }

    /// Run `cmd`; a non-zero exit is an error.
    pub async fn exec(&self, cmd: Cmd) -> Result<Output, NodesError> {
        let out = self.transport.exec(&cmd).await?;
        Ok(out.check(&self.name, &cmd)?)
    }

    /// Run `argv` as root and report whether it exited 0 (no error on
    /// non-zero exits; transport failures are still errors).
    pub async fn probe<I, S>(&self, argv: I) -> Result<bool, NodesError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Ok(self
            .transport
            .exec(&Cmd::new(argv).sudo(true))
            .await?
            .success())
    }

    pub async fn arch(&self) -> Result<Arch, NodesError> {
        let m = self.exec(Cmd::new(["uname", "-m"])).await?.stdout_str();
        Arch::from_uname(&m).ok_or_else(|| NodesError::Arch {
            node: self.name.clone(),
            arch: m.trim().to_owned(),
        })
    }

    pub async fn exists(&self, path: &str) -> Result<bool, NodesError> {
        self.probe(["test", "-e", path]).await
    }

    /// Like [`Remote::exists`], but only an explicit answer counts: a
    /// command that could not run (`sudo` refused, for example) is an error,
    /// not a missing file. For decisions that must not rest on a guess.
    pub async fn present(&self, path: &str) -> Result<bool, NodesError> {
        const SCRIPT: &str = r#"if [ -e "$1" ]; then echo yes; else echo no; fi"#;
        let out = self.run(["sh", "-c", SCRIPT, "sh", path]).await?;
        match out.stdout_str().trim() {
            "yes" => Ok(true),
            "no" => Ok(false),
            _ => Err(NodesError::Unclear {
                node: self.name.clone(),
                path: path.to_owned(),
            }),
        }
    }

    /// SHA-256 of a remote file, `None` if it does not exist.
    pub async fn sha256(&self, path: &str) -> Result<Option<String>, NodesError> {
        let cmd = Cmd::new(["sha256sum", "--", path]).sudo(true);
        let out = self.transport.exec(&cmd).await?;
        if !out.success() {
            return Ok(None);
        }
        Ok(out
            .stdout_str()
            .split_whitespace()
            .next()
            .map(str::to_owned))
    }

    /// Read a remote file as root, `None` if it does not exist.
    pub async fn read(&self, path: &str) -> Result<Option<Vec<u8>>, NodesError> {
        if !self.exists(path).await? {
            return Ok(None);
        }
        Ok(Some(self.transport.get(Path::new(path), true).await?))
    }

    /// Whether `path` has exactly this content and mode.
    pub(crate) async fn holds(
        &self,
        path: &str,
        data: &[u8],
        mode: u32,
    ) -> Result<bool, NodesError> {
        let want = Digest::compute(Algorithm::Sha256, data);
        Ok(self.sha256(path).await?.as_deref() == Some(want.hex())
            && self.mode(path).await? == Some(mode & 0o7777))
    }

    /// Write `data` to `path` (root-owned, `mode`), creating parent
    /// directories. Returns `false` when the file already had that content
    /// and mode.
    pub async fn write(&self, path: &str, data: &[u8], mode: u32) -> Result<bool, NodesError> {
        if self.holds(path, data, mode).await? {
            return Ok(false);
        }
        self.mkdir(parent(path), 0o755).await?;
        self.transport
            .put(data, Path::new(path), mode, true)
            .await?;
        Ok(true)
    }

    /// Upload a local file unless the remote copy already has `digest`.
    /// Returns whether it was uploaded.
    pub async fn upload(
        &self,
        local: &Path,
        digest: &Digest,
        path: &str,
        mode: u32,
    ) -> Result<bool, NodesError> {
        if self.sha256(path).await?.as_deref() == Some(digest.hex()) {
            if self.mode(path).await? != Some(mode & 0o7777) {
                self.run(["chmod", &format!("{:o}", mode & 0o7777), "--", path])
                    .await?;
            }
            return Ok(false);
        }
        let data = tokio::fs::read(local)
            .await
            .map_err(|source| NodesError::Io {
                path: local.to_owned(),
                source,
            })?;
        self.mkdir(parent(path), 0o755).await?;
        self.transport
            .put(&data, Path::new(path), mode, true)
            .await?;
        Ok(true)
    }

    async fn mode(&self, path: &str) -> Result<Option<u32>, NodesError> {
        let out = self
            .transport
            .exec(&Cmd::new(["stat", "-c", "%a", "--", path]).sudo(true))
            .await?;
        if !out.success() {
            return Ok(None);
        }
        Ok(u32::from_str_radix(out.stdout_str().trim(), 8).ok())
    }

    pub async fn mkdir(&self, path: &str, mode: u32) -> Result<(), NodesError> {
        self.run([
            "install",
            "-d",
            "-m",
            &format!("{:o}", mode & 0o7777),
            "--",
            path,
        ])
        .await?;
        Ok(())
    }

    pub async fn remove(&self, paths: &[&str]) -> Result<(), NodesError> {
        let mut argv = vec!["rm", "-rf", "--"];
        argv.extend_from_slice(paths);
        self.run(argv).await?;
        Ok(())
    }

    /// `systemctl <args…>`.
    pub async fn systemctl(&self, args: &[&str]) -> Result<Output, NodesError> {
        let mut argv = vec!["systemctl"];
        argv.extend_from_slice(args);
        self.run(argv).await
    }

    pub async fn is_active(&self, unit: &str) -> Result<bool, NodesError> {
        self.probe(["systemctl", "is-active", "--quiet", unit])
            .await
    }

    /// Poll `argv` (as root) every two seconds until it exits 0.
    pub async fn wait_for<I, S>(
        &self,
        what: &str,
        argv: I,
        timeout: Duration,
    ) -> Result<(), NodesError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let cmd = Cmd::new(argv).sudo(true);
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match self.transport.exec(&cmd).await {
                Ok(o) if o.success() => return Ok(()),
                Ok(_) | Err(ExecError::Failed { .. }) => {}
                Err(e) => return Err(e.into()),
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(NodesError::Timeout {
                    node: self.name.clone(),
                    what: what.to_owned(),
                    seconds: timeout.as_secs(),
                });
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
}

fn parent(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) => "/",
        Some(i) => &path[..i],
        None => ".",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiti_exec::Local;

    #[test]
    fn arch_names() {
        assert_eq!(Arch::from_uname("x86_64\n"), Some(Arch::Amd64));
        assert_eq!(Arch::from_uname("aarch64"), Some(Arch::Arm64));
        assert_eq!(Arch::from_uname("riscv64"), None);
    }

    #[test]
    fn parents() {
        assert_eq!(parent("/etc/rancher/rke2/config.yaml"), "/etc/rancher/rke2");
        assert_eq!(parent("/x"), "/");
    }

    #[tokio::test]
    async fn sha256_of_missing_file_is_none() {
        let r = Remote::new("local", Arc::new(Local::default()));
        // `sudo` may be unavailable in CI: a failed command reads as missing.
        assert_eq!(r.sha256("/nonexistent/kiti").await.unwrap(), None);
    }
}

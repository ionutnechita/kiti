// SPDX-License-Identifier: Apache-2.0
//! Command execution.
//!
//! Commands are **argument vectors**, never shell strings. Transports that
//! must go through a shell (SSH) quote every argument with [`shell_join`].
//!
//! [`Transport`] is the contract every execution target implements
//! ([`Local`] here, SSH in `kiti-ssh`).

mod end;
mod local;
mod quote;

use std::fmt;
use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;

pub use end::EndOnDrop;
pub use local::Local;
pub use quote::{shell_join, shell_quote};

/// A command to run.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Cmd {
    pub argv: Vec<String>,
    /// Extra environment variables. Values are not logged, but with `sudo`
    /// and over SSH they are arguments of `env`, visible in the target's
    /// process list: pass secrets on stdin or in a file.
    pub env: Vec<(String, String)>,
    /// Bytes written to stdin, then stdin is closed.
    pub stdin: Option<Vec<u8>>,
    /// End the command after this long. A local one gets SIGTERM, then
    /// SIGKILL, with the processes it started; see
    /// [`ExecError::Timeout::running`].
    pub timeout: Option<Duration>,
    /// Run through `sudo -n --` (non-interactive; fails if a password is needed).
    pub sudo: bool,
}

impl Cmd {
    pub fn new<I, S>(argv: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            argv: argv.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn sudo(mut self, yes: bool) -> Self {
        self.sudo = yes;
        self
    }

    #[must_use]
    pub fn timeout(mut self, t: Duration) -> Self {
        self.timeout = Some(t);
        self
    }

    #[must_use]
    pub fn stdin(mut self, data: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(data.into());
        self
    }

    #[must_use]
    pub fn env(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.env.push((k.into(), v.into()));
        self
    }

    /// The argv joined by spaces for messages, secrets redacted.
    pub fn display_argv(&self) -> String {
        kiti_core::redact::redact_owned(self.argv.join(" "))
    }

    /// The argv actually executed, with the sudo prefix applied. sudo drops
    /// the variables of its own environment, so [`Cmd::env`] follows it as
    /// `env K=V …`.
    pub fn effective_argv(&self) -> Vec<String> {
        if !self.sudo {
            return self.argv.clone();
        }
        let mut argv: Vec<String> = ["sudo", "-n", "--"].map(str::to_owned).into();
        if !self.env.is_empty() {
            argv.push("env".into());
            argv.extend(self.env.iter().map(|(k, v)| format!("{k}={v}")));
        }
        argv.extend(self.argv.iter().cloned());
        argv
    }
}

/// Whether `name` can be set with `env NAME=value` (a POSIX name).
pub fn valid_env_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
}

/// `Debug` shows the argv but never env values or stdin.
impl fmt::Debug for Cmd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cmd")
            .field("argv", &self.display_argv())
            .field("env", &self.env.iter().map(|(k, _)| k).collect::<Vec<_>>())
            .field("stdin", &self.stdin.as_ref().map(Vec::len))
            .field("timeout", &self.timeout)
            .field("sudo", &self.sudo)
            .finish()
    }
}

/// Create the local file `dst` (mode 0600), which must not exist.
pub fn create_private(dst: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, kiti_core::fs::MODE_SECRET);
    o.open(dst)
}

/// Result of a finished command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    /// Exit code; `None` if killed by a signal.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    pub fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// Turn a non-zero exit into [`ExecError::Failed`].
    pub fn check(self, target: &str, cmd: &Cmd) -> Result<Self, ExecError> {
        if self.success() {
            Ok(self)
        } else {
            Err(ExecError::Failed {
                target: target.to_owned(),
                argv: cmd.display_argv(),
                code: self.code,
                stderr: tail(&self.stderr, 2048),
            })
        }
    }
}

/// The last `max` bytes of `bytes`, secrets redacted (before cutting, so
/// a key block cut in half is still recognised).
fn tail(bytes: &[u8], max: usize) -> String {
    let text = kiti_core::redact::redact_owned(String::from_utf8_lossy(bytes).into_owned());
    let text = text.trim_end();
    let mut start = text.len().saturating_sub(max);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum ExecError {
    #[error("[{target}] cannot start `{program}`")]
    #[diagnostic(code(kiti::exec::spawn))]
    Spawn {
        target: String,
        program: String,
        #[source]
        source: std::io::Error,
    },

    #[error("[{target}] `{argv}` timed out after {after:?}{}", if running.is_empty() { String::new() } else { format!("; still running: {}", running.join(", ")) })]
    #[diagnostic(code(kiti::exec::timeout))]
    Timeout {
        target: String,
        argv: String,
        after: Duration,
        /// Processes of a local command that could not be ended.
        running: Vec<String>,
    },

    #[error("[{target}] `{argv}` failed with {}{}", code.map_or("a signal".to_owned(), |c| format!("exit code {c}")), if stderr.is_empty() { String::new() } else { format!(":\n{stderr}") })]
    #[diagnostic(code(kiti::exec::failed))]
    Failed {
        target: String,
        argv: String,
        code: Option<i32>,
        stderr: String,
    },

    #[error("[{target}] invalid environment variable name `{name}`")]
    #[diagnostic(code(kiti::exec::env_name))]
    EnvName { target: String, name: String },

    #[error("[{target}] empty command")]
    #[diagnostic(code(kiti::exec::empty))]
    Empty { target: String },

    #[error("[{target}] I/O error: {context}")]
    #[diagnostic(code(kiti::exec::io))]
    Io {
        target: String,
        context: String,
        #[source]
        source: std::io::Error,
    },

    /// Transport-specific failure (connection, authentication, protocol).
    #[error("[{target}] {message}")]
    #[diagnostic(code(kiti::exec::transport))]
    Transport {
        target: String,
        message: String,
        #[source]
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },
}

/// Somewhere commands run and files move: the local host, an SSH node, …
#[async_trait]
pub trait Transport: Send + Sync + fmt::Debug {
    /// Human name of the target, used in logs and errors (`day0`, `edge-1`).
    fn target(&self) -> &str;

    /// Run a command and capture its output. A non-zero exit is **not** an
    /// error here; call [`Output::check`] when it should be.
    async fn exec(&self, cmd: &Cmd) -> Result<Output, ExecError>;

    /// Write `data` to `dst` with `mode`, atomically where the target
    /// allows. With `sudo`, the final placement is done as root.
    async fn put(&self, data: &[u8], dst: &Path, mode: u32, sudo: bool) -> Result<(), ExecError>;

    /// Read the whole file at `src`.
    async fn get(&self, src: &Path, sudo: bool) -> Result<Vec<u8>, ExecError>;

    /// Copy the file at `src` to the new local file `dst` (mode 0600)
    /// without holding it in memory. On an error `dst` may be incomplete.
    async fn get_file(&self, src: &Path, dst: &Path, sudo: bool) -> Result<(), ExecError>;

    /// Run and require success.
    async fn run(&self, cmd: &Cmd) -> Result<Output, ExecError> {
        self.exec(cmd).await?.check(self.target(), cmd)
    }
}

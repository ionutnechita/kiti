// SPDX-License-Identifier: Apache-2.0
//! Connection settings for one SSH target.

use std::path::PathBuf;
use std::time::Duration;

use secrecy::SecretString;

/// Default TCP + handshake + authentication deadline.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default interval between keepalive probes on an idle connection.
pub const DEFAULT_KEEPALIVE: Duration = Duration::from_secs(30);

/// How to reach and authenticate to one node.
#[derive(Debug, Clone)]
pub struct SshConfig {
    /// Target label used in logs and errors (`edge-1`).
    pub name: String,
    /// Host name or IP literal (IPv6 without brackets).
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: Auth,
    pub host_key_policy: HostKeyPolicy,
    /// Deadline for TCP connect, key exchange and authentication together.
    pub connect_timeout: Duration,
    /// Send a keepalive after this much silence; the connection is dropped
    /// after three unanswered probes. `None` disables keepalives.
    pub keepalive: Option<Duration>,
    /// Bastion to tunnel through (`direct-tcpip`, like OpenSSH's
    /// `ProxyJump`). Its own host key policy is enforced on its own
    /// connection; its `jump` must be `None` (one hop).
    pub jump: Option<Box<SshConfig>>,
}

impl SshConfig {
    /// Settings with port 22 and default timeouts.
    pub fn new(
        name: impl Into<String>,
        host: impl Into<String>,
        user: impl Into<String>,
        auth: Auth,
        host_key_policy: HostKeyPolicy,
    ) -> Self {
        Self {
            name: name.into(),
            host: host.into(),
            port: 22,
            user: user.into(),
            auth,
            host_key_policy,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            keepalive: Some(DEFAULT_KEEPALIVE),
            jump: None,
        }
    }

    /// Reach the target through `bastion`.
    #[must_use]
    pub fn jump(mut self, bastion: SshConfig) -> Self {
        self.jump = Some(Box::new(bastion));
        self
    }

    #[must_use]
    pub fn port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    #[must_use]
    pub fn connect_timeout(mut self, t: Duration) -> Self {
        self.connect_timeout = t;
        self
    }

    #[must_use]
    pub fn keepalive(mut self, every: Option<Duration>) -> Self {
        self.keepalive = every;
        self
    }
}

/// Client authentication. `Debug` never shows secret material.
#[derive(Debug, Clone)]
pub enum Auth {
    /// A private key in OpenSSH or PEM text form, optionally encrypted.
    Key {
        private_key: SecretString,
        passphrase: Option<SecretString>,
    },
    /// Password authentication.
    Password(SecretString),
    /// Every identity offered by the agent at `SSH_AUTH_SOCK`, in order.
    Agent,
}

/// How the server's host key is verified. There is deliberately no mode
/// that accepts any key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyPolicy {
    /// Exactly this key: an OpenSSH public key line (`ssh-ed25519 AAAA…`)
    /// or a fingerprint (`SHA256:…`).
    Pinned(String),
    /// The host must already be listed in this `known_hosts` file.
    KnownHosts { path: PathBuf },
    /// Trust on first use: like [`KnownHosts`](Self::KnownHosts), but an
    /// unlisted host is accepted and appended. A listed host whose key
    /// differs is still rejected.
    AcceptNew { path: PathBuf },
}

impl HostKeyPolicy {
    /// [`KnownHosts`](Self::KnownHosts) on `~/.ssh/known_hosts`, if `HOME` is set.
    pub fn user_known_hosts() -> Option<Self> {
        default_known_hosts_path().map(|path| Self::KnownHosts { path })
    }
}

/// `~/.ssh/known_hosts`, if `HOME` is set.
pub fn default_known_hosts_path() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".ssh").join("known_hosts"))
}

// SPDX-License-Identifier: Apache-2.0
//! SSH-specific failures. At the [`Transport`](kiti_exec::Transport)
//! boundary they become [`ExecError::Transport`] with the `SshError` as
//! the source, so callers can downcast when they need the detail.

use std::path::PathBuf;
use std::time::Duration;

use kiti_exec::ExecError;

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum SshError {
    #[error("cannot connect to {addr}")]
    #[diagnostic(code(kiti::ssh::connect))]
    Connect {
        addr: String,
        #[source]
        source: std::io::Error,
    },

    #[error("connecting to {addr} timed out after {after:?}")]
    #[diagnostic(code(kiti::ssh::connect_timeout))]
    ConnectTimeout { addr: String, after: Duration },

    #[error("SSH handshake with {addr} failed")]
    #[diagnostic(code(kiti::ssh::handshake))]
    Handshake {
        addr: String,
        #[source]
        source: russh::Error,
    },

    #[error("host {host} is not in {} (presented key {fingerprint})", path.display())]
    #[diagnostic(
        code(kiti::ssh::host_key_unknown),
        help(
            "verify the fingerprint out of band, then add the key to the known_hosts file, \
             pin it, or use the accept-new policy"
        )
    )]
    HostKeyUnknown {
        host: String,
        fingerprint: String,
        path: PathBuf,
    },

    #[error("host key for {host} does not match: presented {fingerprint}, expected {expected}")]
    #[diagnostic(
        code(kiti::ssh::host_key_mismatch),
        help(
            "the host was reinstalled or someone is intercepting the connection; \
             check the key before updating the trusted entry"
        )
    )]
    HostKeyMismatch {
        host: String,
        fingerprint: String,
        /// Where the trusted keys come from (`path:line, …` or `pinned key`).
        expected: String,
    },

    #[error("host key {fingerprint} for {host} is revoked ({}:{line})", path.display())]
    #[diagnostic(code(kiti::ssh::host_key_revoked))]
    HostKeyRevoked {
        host: String,
        fingerprint: String,
        path: PathBuf,
        line: usize,
    },

    #[error("host {host} presented a certificate; host certificates are not supported")]
    #[diagnostic(code(kiti::ssh::host_certificate))]
    HostCertificate { host: String },

    #[error("invalid pinned host key `{pin}`")]
    #[diagnostic(
        code(kiti::ssh::invalid_pin),
        help("use an OpenSSH public key line (`ssh-ed25519 AAAA…`) or `SHA256:<base64>`")
    )]
    InvalidPin { pin: String },

    #[error("cannot {action} {}", path.display())]
    #[diagnostic(code(kiti::ssh::known_hosts))]
    KnownHostsIo {
        action: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("cannot load the private key (wrong passphrase or unsupported format)")]
    #[diagnostic(code(kiti::ssh::key))]
    Key {
        #[source]
        source: russh::keys::Error,
    },

    #[error("server only accepts ssh-rsa (SHA-1) signatures, which kiti refuses")]
    #[diagnostic(code(kiti::ssh::rsa_sha1))]
    RsaSha1Only,

    #[error("SSH agent: {message}")]
    #[diagnostic(
        code(kiti::ssh::agent),
        help("check that SSH_AUTH_SOCK points to a running agent")
    )]
    Agent { message: String },

    #[error("authentication as `{user}` with {method} was rejected")]
    #[diagnostic(code(kiti::ssh::auth))]
    Auth { user: String, method: &'static str },

    #[error("SSH session error while {context}")]
    #[diagnostic(code(kiti::ssh::session))]
    Session {
        context: String,
        #[source]
        source: russh::Error,
    },

    #[error("SFTP error while {context}")]
    #[diagnostic(code(kiti::ssh::sftp))]
    Sftp {
        context: String,
        #[source]
        source: russh_sftp::client::error::Error,
    },

    #[error("invalid environment variable name `{name}`")]
    #[diagnostic(code(kiti::ssh::env_name))]
    EnvName { name: String },

    #[error("via jump host {jump}")]
    #[diagnostic(code(kiti::ssh::jump))]
    Jump {
        jump: String,
        #[source]
        source: Box<SshError>,
    },

    #[error("jump host {jump} could not open a tunnel to {target}")]
    #[diagnostic(
        code(kiti::ssh::tunnel),
        help(
            "check that the jump host reaches the target and allows TCP forwarding (`AllowTcpForwarding`)"
        )
    )]
    Tunnel {
        jump: String,
        target: String,
        #[source]
        source: russh::Error,
    },

    #[error("jump host {jump} has a jump host itself; only one hop is supported")]
    #[diagnostic(code(kiti::ssh::jump_chain))]
    JumpChain { jump: String },
}

impl SshError {
    /// One-line category used as the [`ExecError::Transport`] message; the
    /// full detail stays in the source.
    fn summary(&self) -> &'static str {
        match self {
            Self::Connect { .. }
            | Self::ConnectTimeout { .. }
            | Self::Handshake { .. }
            | Self::Tunnel { .. }
            | Self::JumpChain { .. } => "SSH connection failed",
            Self::HostKeyUnknown { .. }
            | Self::HostKeyMismatch { .. }
            | Self::HostKeyRevoked { .. }
            | Self::HostCertificate { .. }
            | Self::InvalidPin { .. }
            | Self::KnownHostsIo { .. } => "host key verification failed",
            Self::Key { .. } | Self::RsaSha1Only | Self::Agent { .. } | Self::Auth { .. } => {
                "SSH authentication failed"
            }
            Self::Session { .. } => "SSH session failed",
            Self::Sftp { .. } => "SFTP transfer failed",
            Self::EnvName { .. } => "invalid command",
            Self::Jump { source, .. } => source.summary(),
        }
    }

    /// The error itself, or the jump host's error it wraps.
    pub fn innermost(&self) -> &SshError {
        match self {
            Self::Jump { source, .. } => source.innermost(),
            other => other,
        }
    }

    /// True for every host-key verification failure.
    pub fn is_host_key_error(&self) -> bool {
        self.summary() == "host key verification failed"
    }

    pub(crate) fn into_exec(self, target: &str) -> ExecError {
        ExecError::Transport {
            target: target.to_owned(),
            message: self.summary().to_owned(),
            source: Some(Box::new(self)),
        }
    }
}

/// Find the [`SshError`] behind an [`ExecError`] returned by this crate.
pub fn ssh_error(err: &ExecError) -> Option<&SshError> {
    match err {
        ExecError::Transport {
            source: Some(s), ..
        } => s.downcast_ref::<SshError>(),
        _ => None,
    }
}

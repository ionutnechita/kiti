// SPDX-License-Identifier: Apache-2.0
//! SSH transport for kiti.
//!
//! [`SshTransport`] implements [`kiti_exec::Transport`] over one
//! multiplexed SSH connection per node:
//!
//! - host keys are always verified ([`HostKeyPolicy`]: a pinned key, a
//!   `known_hosts` file, or opt-in trust-on-first-use); there is no mode
//!   that accepts any key;
//! - legacy algorithms (CBC ciphers, SHA-1 MACs, `ssh-rsa` SHA-1
//!   signatures) are never negotiated;
//! - commands are argument vectors quoted with [`kiti_exec::shell_join`];
//!   environment variables travel as an `env NAME=VALUE` prefix;
//! - a target can be reached through one jump host
//!   ([`SshConfig::jump`], a `direct-tcpip` tunnel like OpenSSH's
//!   `ProxyJump`); each host key is verified on its own connection;
//! - files are uploaded over SFTP to a fresh `mktemp` path and moved into
//!   place atomically (as root with `sudo` when asked).

mod config;
mod error;
mod hostkey;
mod known_hosts;
mod transport;

pub use config::{
    Auth, DEFAULT_CONNECT_TIMEOUT, DEFAULT_KEEPALIVE, HostKeyPolicy, SshConfig,
    default_known_hosts_path,
};
pub use error::{SshError, ssh_error};
pub use known_hosts::fingerprint_sha256;
pub use transport::SshTransport;

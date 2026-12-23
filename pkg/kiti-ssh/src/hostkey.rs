// SPDX-License-Identifier: Apache-2.0
//! Host-key policy decisions, independent of the network.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use crate::config::HostKeyPolicy;
use crate::error::SshError;
use crate::known_hosts::{self, KnownHosts, Lookup, fingerprint_sha256, host_label};

/// The key a server presented: its type name and wire-format blob.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Presented<'a> {
    pub(crate) key_type: &'a str,
    pub(crate) blob: &'a [u8],
}

/// Accept or reject `key` for `host:port` under `policy`. With
/// [`HostKeyPolicy::AcceptNew`] an unknown host is recorded.
pub(crate) fn verify(
    policy: &HostKeyPolicy,
    host: &str,
    port: u16,
    key: Presented<'_>,
) -> Result<(), SshError> {
    let label = host_label(host, port);
    let fingerprint = fingerprint_sha256(key.blob);
    match policy {
        HostKeyPolicy::Pinned(pin) => {
            if pin_matches(pin, key.blob)? {
                Ok(())
            } else {
                Err(SshError::HostKeyMismatch {
                    host: label,
                    fingerprint,
                    expected: format!("pinned key {}", pin_fingerprint(pin)?),
                })
            }
        }
        HostKeyPolicy::KnownHosts { path } | HostKeyPolicy::AcceptNew { path } => {
            let kh = KnownHosts::load(path).map_err(|source| SshError::KnownHostsIo {
                action: "read",
                path: path.clone(),
                source,
            })?;
            match kh.lookup(host, port, key.blob) {
                Lookup::Trusted { .. } => Ok(()),
                Lookup::Revoked { line } => Err(SshError::HostKeyRevoked {
                    host: label,
                    fingerprint,
                    path: path.clone(),
                    line,
                }),
                Lookup::Mismatch { lines } => Err(SshError::HostKeyMismatch {
                    host: label,
                    fingerprint,
                    expected: lines
                        .iter()
                        .map(|l| format!("{}:{l}", kh.path().display()))
                        .collect::<Vec<_>>()
                        .join(", "),
                }),
                Lookup::Unknown => {
                    if !matches!(policy, HostKeyPolicy::AcceptNew { .. }) {
                        return Err(SshError::HostKeyUnknown {
                            host: label,
                            fingerprint,
                            path: path.clone(),
                        });
                    }
                    known_hosts::append(path, host, port, key.key_type, key.blob).map_err(
                        |source| SshError::KnownHostsIo {
                            action: "append to",
                            path: path.clone(),
                            source,
                        },
                    )?;
                    tracing::warn!(
                        host = %label,
                        %fingerprint,
                        path = %path.display(),
                        "new host key trusted on first use"
                    );
                    Ok(())
                }
            }
        }
    }
}

/// Key types the policy expects for this host, most preferred first.
pub(crate) fn expected_key_types(policy: &HostKeyPolicy, host: &str, port: u16) -> Vec<String> {
    match policy {
        HostKeyPolicy::Pinned(pin) => pin
            .split_ascii_whitespace()
            .next()
            .filter(|t| !t.starts_with("SHA256:"))
            .map(|t| vec![t.to_owned()])
            .unwrap_or_default(),
        HostKeyPolicy::KnownHosts { path } | HostKeyPolicy::AcceptNew { path } => {
            KnownHosts::load(path)
                .map(|k| k.key_types(host, port))
                .unwrap_or_default()
        }
    }
}

fn invalid(pin: &str) -> SshError {
    SshError::InvalidPin {
        pin: pin.chars().take(80).collect(),
    }
}

/// The SHA256 fingerprint a pin refers to.
fn pin_fingerprint(pin: &str) -> Result<String, SshError> {
    let pin = pin.trim();
    if pin.starts_with("SHA256:") {
        return Ok(pin.trim_end_matches('=').to_owned());
    }
    let mut f = pin.split_ascii_whitespace();
    let (Some(_ty), Some(b64)) = (f.next(), f.next()) else {
        return Err(invalid(pin));
    };
    let blob = STANDARD.decode(b64).map_err(|_| invalid(pin))?;
    Ok(fingerprint_sha256(&blob))
}

fn pin_matches(pin: &str, blob: &[u8]) -> Result<bool, SshError> {
    let fp = pin_fingerprint(pin)?;
    if fp.len() <= "SHA256:".len() {
        return Err(invalid(pin));
    }
    Ok(fp == fingerprint_sha256(blob))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    const ED: &str = "AAAAC3NzaC1lZDI1NTE5AAAAILPhVzNvCfZ98cu6alQLK4afOplH3lImna5qlRA0+IBI";

    fn blob() -> Vec<u8> {
        STANDARD.decode(ED).unwrap()
    }

    fn key(blob: &[u8]) -> Presented<'_> {
        Presented {
            key_type: "ssh-ed25519",
            blob,
        }
    }

    #[test]
    fn pinned_key_line_and_fingerprint() {
        let b = blob();
        let line = HostKeyPolicy::Pinned(format!("ssh-ed25519 {ED} comment"));
        verify(&line, "n", 22, key(&b)).unwrap();
        let fp = HostKeyPolicy::Pinned("SHA256:g9tPXMhZ7IAmbeBG3GTv+kDZw+taKy8Ap+NB3OWYoj8".into());
        verify(&fp, "n", 22, key(&b)).unwrap();
        assert_eq!(expected_key_types(&line, "n", 22), ["ssh-ed25519"]);
        assert!(expected_key_types(&fp, "n", 22).is_empty());
    }

    #[test]
    fn pinned_mismatch_shows_both_fingerprints() {
        let other = b"other".to_vec();
        let p = HostKeyPolicy::Pinned(format!("ssh-ed25519 {ED}"));
        let e = verify(&p, "n", 2222, key(&other)).unwrap_err();
        let msg = e.to_string();
        assert!(matches!(e, SshError::HostKeyMismatch { .. }), "{msg}");
        assert!(msg.contains(&fingerprint_sha256(&other)), "{msg}");
        assert!(msg.contains("g9tPXMhZ7IAm"), "{msg}");
        assert!(msg.contains("[n]:2222"), "{msg}");
        assert!(e.is_host_key_error());
    }

    #[test]
    fn invalid_pin_is_rejected() {
        for pin in ["", "ssh-ed25519", "ssh-ed25519 !!!", "SHA256:"] {
            let e = verify(&HostKeyPolicy::Pinned(pin.into()), "n", 22, key(b"x")).unwrap_err();
            assert!(matches!(e, SshError::InvalidPin { .. }), "{pin}: {e}");
        }
    }

    #[test]
    fn known_hosts_unknown_mismatch_and_revoked() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("known_hosts");
        let p = HostKeyPolicy::KnownHosts { path: path.clone() };
        let b = blob();

        // Missing file: unknown, and nothing is written.
        let e = verify(&p, "n", 22, key(&b)).unwrap_err();
        assert!(matches!(e, SshError::HostKeyUnknown { .. }), "{e}");
        assert!(!path.exists());

        std::fs::write(
            &path,
            format!("# x\nn ssh-ed25519 {}\n", STANDARD.encode(b"old")),
        )
        .unwrap();
        let e = verify(&p, "n", 22, key(&b)).unwrap_err();
        let msg = e.to_string();
        assert!(msg.contains(&format!("{}:2", path.display())), "{msg}");
        assert!(msg.contains("SHA256:g9tPXMhZ7IAm"), "{msg}");

        let text = format!("@revoked * ssh-ed25519 {ED}\nn ssh-ed25519 {ED}\n");
        std::fs::write(&path, text).unwrap();
        let e = verify(&p, "n", 22, key(&b)).unwrap_err();
        assert!(matches!(e, SshError::HostKeyRevoked { line: 1, .. }), "{e}");
    }

    #[test]
    fn accept_new_appends_then_pins() {
        let d = tempfile::tempdir().unwrap();
        let path: PathBuf = d.path().join(".ssh/known_hosts");
        let p = HostKeyPolicy::AcceptNew { path: path.clone() };
        let b = blob();
        verify(&p, "n", 2222, key(&b)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, format!("[n]:2222 ssh-ed25519 {ED}\n"));
        // Second time it is trusted without writing.
        verify(&p, "n", 2222, key(&b)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        // A different key for the same host is now a mismatch.
        let e = verify(&p, "n", 2222, key(b"evil")).unwrap_err();
        assert!(matches!(e, SshError::HostKeyMismatch { .. }), "{e}");
        // And the strict policy accepts what was recorded.
        verify(&HostKeyPolicy::KnownHosts { path }, "n", 2222, key(&b)).unwrap();
    }
}

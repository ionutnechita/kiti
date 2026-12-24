// SPDX-License-Identifier: Apache-2.0
//! SSH keys: the host key kiti generates per node, and the login public key
//! derived from the node's private key.

use std::path::Path;

use kiti_core::fs::{MODE_PUBLIC, MODE_SECRET, write_atomic};
use russh::keys::ssh_key::LineEnding;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::{PrivateKey, decode_secret_key};
use secrecy::{ExposeSecret, SecretString};

use crate::config::HostKey;
use crate::{OsError, io};

/// File names below `.kiti/os/<node>/`; `kiti-nodes` pins the `.pub`.
pub(crate) const HOST_KEY: &str = "ssh_host_ed25519_key";

/// The node's host key, generated (ed25519) on first use and kept 0600.
pub(crate) fn host_key(dir: &Path, node: &str) -> Result<HostKey, OsError> {
    let private = dir.join(HOST_KEY);
    let public = dir.join(format!("{HOST_KEY}.pub"));
    if let (Ok(priv_pem), Ok(pub_line)) = (
        std::fs::read_to_string(&private),
        std::fs::read_to_string(&public),
    ) && PrivateKey::from_openssh(&priv_pem).is_ok()
    {
        return Ok(HostKey {
            private_openssh: priv_pem,
            public_openssh: pub_line.trim().to_owned(),
        });
    }
    let key = generate(node);
    let pem = key
        .to_openssh(LineEnding::LF)
        .expect("ed25519 keys encode")
        .to_string();
    let line = key.public_key().to_openssh().expect("ed25519 keys encode");
    write_atomic(&private, pem.as_bytes(), MODE_SECRET).map_err(io(&private))?;
    write_atomic(&public, format!("{line}\n").as_bytes(), MODE_PUBLIC).map_err(io(&public))?;
    Ok(HostKey {
        private_openssh: pem,
        public_openssh: line,
    })
}

fn generate(comment: &str) -> PrivateKey {
    let seed: [u8; 32] = rand::random();
    let mut key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
    key.set_comment(comment);
    key
}

/// `ssh-<type> AAAA…` of an (unencrypted) OpenSSH or PEM private key.
pub(crate) fn public_of(private: &SecretString) -> Result<String, String> {
    let key = decode_secret_key(private.expose_secret(), None).map_err(|e| {
        format!("cannot read the private key (encrypted keys are not supported): {e}")
    })?;
    let mut public = key.public_key().clone();
    public.set_comment("");
    public.to_openssh().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_key_is_generated_once() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let a = host_key(d.path(), "bm-1").unwrap();
        assert!(a.public_openssh.starts_with("ssh-ed25519 "));
        assert!(a.public_openssh.ends_with(" bm-1"));
        assert!(a.private_openssh.contains("BEGIN OPENSSH PRIVATE KEY"));
        let b = host_key(d.path(), "bm-1").unwrap();
        assert_eq!(a.public_openssh, b.public_openssh);
        let mode = std::fs::metadata(d.path().join(HOST_KEY))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_ne!(generate("x").public_key(), generate("x").public_key());
    }

    #[test]
    fn derives_public_key() {
        let k = generate("me");
        let pem = SecretString::from(k.to_openssh(LineEnding::LF).unwrap().to_string());
        let line = public_of(&pem).unwrap();
        assert_eq!(
            line,
            k.public_key().to_openssh().unwrap().trim_end_matches(" me")
        );
        assert!(public_of(&SecretString::from("garbage")).is_err());
    }
}

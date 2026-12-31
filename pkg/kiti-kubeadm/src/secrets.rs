// SPDX-License-Identifier: Apache-2.0
//! Join secrets: the bootstrap token and the certificate key, generated
//! once and stored in the workspace (0600), and the CA public-key hash
//! joining nodes pin.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use kiti_artifact::{Algorithm, Digest};
use kiti_core::Workspace;
use kiti_core::fs::{MODE_DIR_PRIVATE, MODE_SECRET, ensure_dir, write_atomic};
use secrecy::{ExposeSecret, SecretString};
use serde_json::json;

use crate::KubeadmError;
use crate::render::JoinSecrets;

pub(crate) fn secrets_dir(ws: &Workspace) -> PathBuf {
    ws.state_dir().join("secrets")
}

pub(crate) fn token_file(ws: &Workspace) -> PathBuf {
    secrets_dir(ws).join("kubeadm-token")
}

pub(crate) fn certificate_key_file(ws: &Workspace) -> PathBuf {
    secrets_dir(ws).join("kubeadm-certificate-key")
}

const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";

fn random_chars(n: usize) -> String {
    let mut out = String::with_capacity(n);
    while out.len() < n {
        let b: u8 = rand::random();
        // Rejection sampling keeps the distribution uniform (252 = 7 * 36).
        if b < 252 {
            out.push(char::from(ALPHABET[usize::from(b) % ALPHABET.len()]));
        }
    }
    out
}

/// A new random bootstrap token (`id.secret`).
pub(crate) fn new_token() -> String {
    format!("{}.{}", random_chars(6), random_chars(16))
}

pub(crate) fn is_token(s: &str) -> bool {
    let ok = |p: &str, n: usize| p.len() == n && p.bytes().all(|c| ALPHABET.contains(&c));
    s.split_once('.')
        .is_some_and(|(id, secret)| ok(id, 6) && ok(secret, 16))
}

fn load_or_generate(
    path: &Path,
    generate: impl FnOnce() -> String,
) -> Result<String, KubeadmError> {
    match std::fs::read_to_string(path) {
        Ok(s) if !s.trim().is_empty() => return Ok(s.trim().to_owned()),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(KubeadmError::Io {
                path: path.to_owned(),
                source,
            });
        }
    }
    if let Some(dir) = path.parent() {
        ensure_dir(dir, MODE_DIR_PRIVATE).map_err(|source| KubeadmError::Io {
            path: dir.to_owned(),
            source,
        })?;
    }
    let value = generate();
    write_atomic(path, value.as_bytes(), MODE_SECRET).map_err(|source| KubeadmError::Io {
        path: path.to_owned(),
        source,
    })?;
    Ok(value)
}

/// The kit's token (`spec.cluster.token`) or the stored/generated one,
/// and the stored/generated certificate key.
pub(crate) fn join_secrets(
    ws: &Workspace,
    configured: Option<&kiti_core::SecretRef>,
    base_dir: &Path,
) -> Result<JoinSecrets, KubeadmError> {
    let token = match configured {
        Some(r) => r
            .resolve(base_dir)
            .map_err(KubeadmError::Secret)?
            .expose_secret()
            .to_owned(),
        None => load_or_generate(&token_file(ws), new_token)?,
    };
    if !is_token(&token) {
        return Err(KubeadmError::BadToken);
    }
    let certificate_key = load_or_generate(&certificate_key_file(ws), new_certificate_key)?;
    for v in [&token, &certificate_key] {
        kiti_core::redact::register(&SecretString::from(v.clone()));
    }
    Ok(JoinSecrets {
        token,
        certificate_key,
    })
}

/// A random certificate key (32 bytes, hex), as `kubeadm certs certificate-key`.
pub(crate) fn new_certificate_key() -> String {
    hex::encode(rand::random::<[u8; 32]>())
}

/// Forget the generated secrets (after the cluster is removed). Returns
/// whether there were any.
pub(crate) fn forget(ws: &Workspace) -> Result<bool, KubeadmError> {
    let mut any = false;
    for p in [token_file(ws), certificate_key_file(ws)] {
        match std::fs::remove_file(&p) {
            Ok(()) => any = true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => return Err(KubeadmError::Io { path: p, source }),
        }
    }
    Ok(any)
}

/// `sha256:<hex>` of the CA certificate's `SubjectPublicKeyInfo`, as
/// `kubeadm join --discovery-token-ca-cert-hash` expects, from the
/// `certificate-authority-data` of an admin kubeconfig.
pub(crate) fn ca_cert_hash(kubeconfig: &[u8]) -> Result<String, KubeadmError> {
    let bad = |m: &str| KubeadmError::Ca(m.to_owned());
    let doc: serde_norway::Value =
        serde_norway::from_slice(kubeconfig).map_err(|e| KubeadmError::Ca(e.to_string()))?;
    let b64 = doc["clusters"][0]["cluster"]["certificate-authority-data"]
        .as_str()
        .ok_or_else(|| bad("no certificate-authority-data"))?;
    let pem = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .map_err(|e| KubeadmError::Ca(e.to_string()))?;
    let (_, pem) =
        x509_parser::pem::parse_x509_pem(&pem).map_err(|e| KubeadmError::Ca(e.to_string()))?;
    let cert = pem
        .parse_x509()
        .map_err(|e| KubeadmError::Ca(e.to_string()))?;
    let spki = cert.tbs_certificate.subject_pki.raw;
    Ok(format!(
        "sha256:{}",
        Digest::compute(Algorithm::Sha256, spki).hex()
    ))
}

/// The bootstrap-token Secret, valid until `expiration` (RFC 3339).
pub(crate) fn bootstrap_secret(token: &str, expiration: &str) -> serde_json::Value {
    let (id, secret) = token.split_once('.').unwrap_or((token, ""));
    json!({
        "apiVersion": "v1",
        "kind": "Secret",
        "type": "bootstrap.kubernetes.io/token",
        "metadata": {"name": format!("bootstrap-token-{id}"), "namespace": "kube-system"},
        "stringData": {
            "description": "kiti: joins nodes",
            "token-id": id,
            "token-secret": secret,
            "expiration": expiration,
            "usage-bootstrap-authentication": "true",
            "usage-bootstrap-signing": "true",
            "auth-extra-groups": "system:bootstrappers:kubeadm:default-node-token",
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_secrets_are_stable_and_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path());
        let a = join_secrets(&ws, None, dir.path()).unwrap();
        assert!(is_token(&a.token), "bad token format");
        assert_eq!(a.certificate_key.len(), 64);
        let b = join_secrets(&ws, None, dir.path()).unwrap();
        assert_eq!(a.token, b.token);
        assert_eq!(a.certificate_key, b.certificate_key);
        let mode = std::fs::metadata(token_file(&ws))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        forget(&ws).unwrap();
        assert!(!token_file(&ws).exists());
        forget(&ws).unwrap();
    }

    #[test]
    fn join_secrets_are_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path());
        ensure_dir(&secrets_dir(&ws), MODE_DIR_PRIVATE).unwrap();
        // One secret read back, one generated.
        std::fs::write(token_file(&ws), "zyxwvu.9876543210zyxwvu\n").unwrap();
        let s = join_secrets(&ws, None, dir.path()).unwrap();
        for v in [&s.token, &s.certificate_key] {
            let shown = kiti_core::redact::redact_owned(format!("unknown value {v} given"));
            assert!(!shown.contains(v.as_str()), "a join secret is not redacted");
        }
    }

    #[test]
    fn configured_token_wins_and_is_checked() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path());
        let good = kiti_core::SecretRef::Value("abcdef.0123456789abcdef".into());
        assert_eq!(
            join_secrets(&ws, Some(&good), dir.path()).unwrap().token,
            "abcdef.0123456789abcdef"
        );
        let bad = kiti_core::SecretRef::Value("nope".into());
        assert!(matches!(
            join_secrets(&ws, Some(&bad), dir.path()),
            Err(KubeadmError::BadToken)
        ));
    }

    #[test]
    fn ca_hash_of_kubeconfig() {
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec!["ca".into()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(cert.pem());
        let kc = format!(
            "clusters:\n- cluster:\n    certificate-authority-data: {b64}\n    server: https://x:6443\n  name: k\n"
        );
        let want = format!(
            "sha256:{}",
            Digest::compute(
                Algorithm::Sha256,
                &rcgen::PublicKeyData::subject_public_key_info(&key)
            )
            .hex()
        );
        assert_eq!(ca_cert_hash(kc.as_bytes()).unwrap(), want);
        assert!(ca_cert_hash(b"clusters: []").is_err());
    }

    #[test]
    fn bootstrap_secret_shape() {
        let s = bootstrap_secret("abcdef.0123456789abcdef", "2030-01-01T00:00:00Z");
        assert_eq!(s["metadata"]["name"], "bootstrap-token-abcdef");
        assert_eq!(s["stringData"]["token-secret"], "0123456789abcdef");
        assert_eq!(s["type"], "bootstrap.kubernetes.io/token");
    }
}

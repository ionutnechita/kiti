// SPDX-License-Identifier: Apache-2.0
use std::fmt;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use kiti_core::SecretRef;
use kiti_core::fs::{MODE_SECRET, write_atomic};
use secrecy::{ExposeSecret, SecretString};

use crate::RegistryError;

/// Registry login.
#[derive(Clone)]
pub struct Credentials {
    pub username: String,
    pub password: SecretString,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

/// The registry password: from the kit's [`SecretRef`] when given,
/// otherwise the one stored at `store` (generated on first use, 0600).
///
/// Returns the password and whether it was newly generated.
pub fn load_or_generate_password(
    configured: Option<&SecretRef>,
    base_dir: &Path,
    store: &Path,
) -> Result<(SecretString, bool), RegistryError> {
    if let Some(r) = configured {
        return Ok((r.resolve(base_dir)?, false));
    }
    match std::fs::read_to_string(store) {
        Ok(s) if !s.trim().is_empty() => {
            let pw = SecretString::from(s.trim().to_owned());
            kiti_core::redact::register(&pw);
            return Ok((pw, false));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(RegistryError::Io {
                path: store.to_owned(),
                source,
            });
        }
    }
    let bytes: [u8; 24] = rand::random();
    let password = URL_SAFE_NO_PAD.encode(bytes);
    write_atomic(store, password.as_bytes(), MODE_SECRET).map_err(|source| RegistryError::Io {
        path: store.to_owned(),
        source,
    })?;
    let pw = SecretString::from(password);
    kiti_core::redact::register(&pw);
    Ok((pw, true))
}

/// One `htpasswd` line (`user:$2y$…`, bcrypt cost 10).
pub fn htpasswd_line(creds: &Credentials) -> Result<String, RegistryError> {
    let parts = bcrypt::hash_with_result(creds.password.expose_secret(), 10)
        .map_err(RegistryError::Hash)?;
    Ok(format!(
        "{}:{}\n",
        creds.username,
        parts.format_for_version(bcrypt::Version::TwoY)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_once_then_reuses() {
        let d = tempfile::tempdir().unwrap();
        let store = d.path().join("pw");
        let (a, fresh) = load_or_generate_password(None, d.path(), &store).unwrap();
        assert!(fresh);
        assert_eq!(a.expose_secret().len(), 32);
        let (b, fresh) = load_or_generate_password(None, d.path(), &store).unwrap();
        assert!(!fresh);
        assert_eq!(a.expose_secret(), b.expose_secret());
    }

    #[test]
    fn configured_ref_wins() {
        let d = tempfile::tempdir().unwrap();
        let r = SecretRef::Value("given".into());
        let (p, fresh) =
            load_or_generate_password(Some(&r), d.path(), &d.path().join("pw")).unwrap();
        assert_eq!((p.expose_secret(), fresh), ("given", false));
        assert!(!d.path().join("pw").exists());
    }

    #[test]
    fn htpasswd_verifies() {
        let c = Credentials {
            username: "admin".into(),
            password: SecretString::from("pw".to_owned()),
        };
        let line = htpasswd_line(&c).unwrap();
        let (user, hash) = line.trim_end().split_once(':').unwrap();
        assert_eq!(user, "admin");
        assert!(hash.starts_with("$2y$10$"));
        assert!(bcrypt::verify("pw", hash).unwrap());
        assert!(!format!("{c:?}").contains("pw\""));
    }
}

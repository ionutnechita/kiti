// SPDX-License-Identifier: Apache-2.0
//! Bring-your-own CA and certificates, CA rotation with a trust overlap,
//! and listing what the store holds.
//!
//! ```text
//! ca/ca.crt, ca/ca.key   the CA issuing certificates now
//! ca/previous.crt        the CA before the last rotation, still trusted
//! ```

use super::{
    BundlePaths, CA_CERT, CA_DIR, Ca, IssueReason, Leaf, LeafStatus, MODE_PUBLIC, MODE_SECRET, Pki,
    TLS_CERT, TLS_KEY, make_private_dir, read_bundle, read_optional, write,
};
use crate::cert::{self, CertInfo};
use crate::error::{PkiError, Result, io_err};
use crate::options::CaOptions;
use rcgen::KeyPair;
use time::OffsetDateTime;

/// The CA certificate kept trusted after a rotation, in the CA directory.
pub const PREVIOUS_CA: &str = "previous.crt";

/// One certificate of the store, for listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredCert {
    /// `ca`, `ca-previous` or the bundle name.
    pub name: String,
    pub path: std::path::PathBuf,
    pub info: CertInfo,
}

impl Pki {
    /// Import the organisation's CA (`cert_pem` with `key_pem`).
    ///
    /// It must be a CA allowed to sign certificates, match its key and be
    /// valid now (an intermediate of another root is fine). With a CA
    /// already in the store, the same certificate is a no-op; a different
    /// one is [`PkiError::CaDiffers`]: replacing it is [`Pki::rotate_ca_to`].
    pub fn import_ca(&self, cert_pem: &str, key_pem: &str) -> Result<Ca> {
        if let Some(ca) = self.load_ca()? {
            if same_cert(ca.cert_pem(), cert_pem) {
                return Ok(ca);
            }
            return Err(PkiError::CaDiffers {
                path: ca.cert_path().to_owned(),
            });
        }
        tracing::info!(dir = %self.ca_dir().display(), "importing CA");
        self.write_ca_files(cert_pem, key_pem)
    }

    /// Replace the CA with `import` (certificate and key PEM) or, without
    /// it, a newly generated one. The replaced certificate is kept as
    /// [`PREVIOUS_CA`] and stays in [`Pki::trust_bundle`] until
    /// [`Pki::forget_previous_ca`], so nodes trusting either keep working
    /// while they are reconfigured. Leaves are reissued by their next
    /// [`Pki::ensure_leaf`] (they no longer verify against the new CA).
    pub fn rotate_ca_to(&self, opts: &CaOptions, import: Option<(&str, &str)>) -> Result<Ca> {
        let old = self.load_ca()?;
        if let (Some(old), Some((cert, _))) = (&old, import)
            && same_cert(old.cert_pem(), cert)
        {
            return Err(PkiError::InvalidOptions(
                "the CA to rotate to is the current one".into(),
            ));
        }
        if let Some((cert, key)) = import {
            // Validate before touching the current files.
            Ca::from_parts(
                cert.to_owned(),
                key.to_owned(),
                self.ca_dir().join(CA_CERT),
                self.ca_dir().join(super::CA_KEY),
                OffsetDateTime::now_utc(),
            )?;
        }
        if let Some(old) = &old {
            write(&self.previous_path(), old.cert_pem(), MODE_PUBLIC)?;
        }
        match import {
            Some((cert, key)) => {
                tracing::warn!(dir = %self.ca_dir().display(), "rotating to the imported CA");
                self.write_ca_files(cert, key)
            }
            None => self.rotate_ca(opts),
        }
    }

    /// The CA certificate replaced by the last rotation, if still trusted.
    pub fn previous_ca(&self) -> Result<Option<String>> {
        read_optional(&self.previous_path())
    }

    /// Stop trusting the CA replaced by the last rotation. Returns whether
    /// there was one.
    pub fn forget_previous_ca(&self) -> Result<bool> {
        let p = self.previous_path();
        match std::fs::remove_file(&p) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(io_err(p)(e)),
        }
    }

    /// PEM bundle clients should trust: the current CA, then the previous
    /// one during a rotation. `None` before a CA exists.
    pub fn trust_bundle(&self) -> Result<Option<String>> {
        let Some(ca) = self.load_ca()? else {
            return Ok(None);
        };
        let mut out = ca.cert_pem().to_owned();
        if let Some(prev) = self.previous_ca()? {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&prev);
        }
        Ok(Some(out))
    }

    /// Use a certificate the organisation issued as bundle `name`: its key
    /// must match, it must be signed by `ca`, not be a CA and be valid now.
    /// Unchanged files are reused ([`LeafStatus::Reused`]).
    pub fn import_leaf(&self, ca: &Ca, name: &str, cert_pem: &str, key_pem: &str) -> Result<Leaf> {
        let dir = self.bundle_dir(name)?;
        let bad = |reason: String| PkiError::LeafImport {
            name: name.to_owned(),
            reason,
        };
        let der = cert::pem_to_der(cert_pem).map_err(bad)?;
        let x509 = cert::parse_der(&der).map_err(bad)?;
        let key = KeyPair::from_pem(key_pem).map_err(|e| bad(e.to_string()))?;
        if !cert::key_matches(&key, &x509) {
            return Err(bad("the key does not match the certificate".into()));
        }
        let ca_x509 = cert::parse_der(ca.cert_der()).map_err(bad)?;
        if x509.issuer().as_raw() != ca_x509.subject().as_raw()
            || x509.verify_signature(Some(ca_x509.public_key())).is_err()
        {
            return Err(bad("not signed by the workspace CA".into()));
        }
        if x509.is_ca() {
            return Err(bad("a CA certificate cannot serve TLS".into()));
        }
        let now = OffsetDateTime::now_utc();
        if !x509
            .validity()
            .is_valid_at(x509_parser::time::ASN1Time::from(now))
        {
            return Err(bad("not valid now (expired or not yet valid)".into()));
        }
        drop((x509, ca_x509));
        let paths = BundlePaths::new(&dir);
        let unchanged = read_bundle(&paths)?
            .is_some_and(|(c, k)| same_cert(&c, cert_pem) && k.trim() == key_pem.trim());
        let status = if unchanged {
            LeafStatus::Reused
        } else {
            make_private_dir(self.root())?;
            make_private_dir(&dir)?;
            write(&paths.key, key_pem, MODE_SECRET)?;
            write(&paths.cert, cert_pem, MODE_PUBLIC)?;
            LeafStatus::Issued(IssueReason::Imported)
        };
        if read_optional(&paths.ca)?.as_deref() != Some(ca.cert_pem()) {
            write(&paths.ca, ca.cert_pem(), MODE_PUBLIC)?;
        }
        Leaf::new(name, cert_pem.to_owned(), key_pem.to_owned(), paths, status)
    }

    /// Delete every leaf certificate and key so that the next
    /// [`Pki::ensure_leaf`] of each bundle issues a fresh one. Returns the
    /// bundle names.
    pub fn reissue_leaves(&self) -> Result<Vec<String>> {
        let mut names = Vec::new();
        for name in self.bundle_names()? {
            let dir = self.root().join(&name);
            for f in [TLS_CERT, TLS_KEY] {
                let p = dir.join(f);
                match std::fs::remove_file(&p) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(io_err(p)(e)),
                }
            }
            names.push(name);
        }
        Ok(names)
    }

    /// Every certificate in the store: the CA, the previous CA, then the
    /// bundles by name.
    pub fn list(&self) -> Result<Vec<StoredCert>> {
        let mut out = Vec::new();
        let mut push = |name: &str, path: std::path::PathBuf| -> Result<()> {
            if let Some(pem) = read_optional(&path)? {
                out.push(StoredCert {
                    name: name.to_owned(),
                    info: CertInfo::from_pem(&pem)?,
                    path,
                });
            }
            Ok(())
        };
        push("ca", self.ca_dir().join(CA_CERT))?;
        push("ca-previous", self.previous_path())?;
        for name in self.bundle_names()? {
            let p = self.root().join(&name).join(TLS_CERT);
            push(&name, p)?;
        }
        Ok(out)
    }

    fn previous_path(&self) -> std::path::PathBuf {
        self.ca_dir().join(PREVIOUS_CA)
    }

    fn bundle_names(&self) -> Result<Vec<String>> {
        let entries = match std::fs::read_dir(self.root()) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io_err(self.root())(e)),
        };
        let mut names = Vec::new();
        for e in entries {
            let e = e.map_err(io_err(self.root()))?;
            let name = e.file_name().to_string_lossy().into_owned();
            if name != CA_DIR && e.path().is_dir() && super::check_bundle_name(&name).is_ok() {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    /// Validate and write the CA files (key first, both atomically).
    fn write_ca_files(&self, cert_pem: &str, key_pem: &str) -> Result<Ca> {
        let dir = self.ca_dir();
        let cert_path = dir.join(CA_CERT);
        let key_path = dir.join(super::CA_KEY);
        let ca = Ca::from_parts(
            cert_pem.to_owned(),
            key_pem.to_owned(),
            cert_path.clone(),
            key_path.clone(),
            OffsetDateTime::now_utc(),
        )?;
        make_private_dir(self.root())?;
        make_private_dir(&dir)?;
        write(&key_path, key_pem, MODE_SECRET)?;
        write(&cert_path, cert_pem, MODE_PUBLIC)?;
        Ok(ca)
    }
}

/// Same certificate, ignoring PEM whitespace differences.
fn same_cert(a: &str, b: &str) -> bool {
    match (cert::pem_to_der(a), cert::pem_to_der(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LeafOptions, Usage};

    fn other_ca() -> (String, String) {
        let d = tempfile::tempdir().unwrap();
        let ca = Pki::open(d.path())
            .ensure_ca(&CaOptions {
                common_name: "Example Corp Root".into(),
                ..CaOptions::default()
            })
            .unwrap();
        (ca.cert_pem().to_owned(), ca.key_pem().to_owned())
    }

    #[test]
    fn import_validates_and_is_idempotent() {
        let d = tempfile::tempdir().unwrap();
        let pki = Pki::open(d.path());
        let (cert, key) = other_ca();
        let (_, other_key) = other_ca();
        assert!(matches!(
            pki.import_ca(&cert, &other_key),
            Err(PkiError::CaKeyMismatch { .. })
        ));
        assert!(
            pki.load_ca().unwrap().is_none(),
            "nothing written on failure"
        );
        let ca = pki.import_ca(&cert, &key).unwrap();
        assert!(ca.info().unwrap().subject.contains("Example Corp Root"));
        assert_eq!(pki.import_ca(&cert, &key).unwrap().cert_pem(), cert);
        let (cert2, key2) = other_ca();
        assert!(matches!(
            pki.import_ca(&cert2, &key2),
            Err(PkiError::CaDiffers { .. })
        ));

        // A leaf is not a CA.
        let leaf = pki
            .ensure_leaf(
                &ca,
                "web",
                &LeafOptions::new("web", Usage::ServerAuth).dns("web"),
            )
            .unwrap();
        let d2 = tempfile::tempdir().unwrap();
        assert!(matches!(
            Pki::open(d2.path()).import_ca(leaf.cert_pem(), leaf.key_pem()),
            Err(PkiError::NotCa { .. })
        ));
    }

    #[test]
    fn rotation_keeps_the_previous_ca_trusted() {
        let d = tempfile::tempdir().unwrap();
        let pki = Pki::open(d.path());
        let old = pki.ensure_ca(&CaOptions::default()).unwrap();
        let opts = LeafOptions::new("registry", Usage::ServerAuth).dns("localhost");
        pki.ensure_leaf(&old, "registry", &opts).unwrap();

        let (cert, key) = other_ca();
        let new = pki
            .rotate_ca_to(&CaOptions::default(), Some((&cert, &key)))
            .unwrap();
        assert_eq!(new.cert_pem(), cert);
        assert_eq!(pki.previous_ca().unwrap().as_deref(), Some(old.cert_pem()));
        let bundle = pki.trust_bundle().unwrap().unwrap();
        assert!(bundle.starts_with(&cert) && bundle.ends_with(old.cert_pem()));
        let leaf = pki.ensure_leaf(&new, "registry", &opts).unwrap();
        assert_eq!(
            *leaf.status(),
            LeafStatus::Issued(IssueReason::NotSignedByCa)
        );

        let names: Vec<_> = pki.list().unwrap().into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["ca", "ca-previous", "registry"]);

        assert!(
            pki.rotate_ca_to(&CaOptions::default(), Some((&cert, &key)))
                .is_err()
        );
        let gen3 = pki.rotate_ca_to(&CaOptions::default(), None).unwrap();
        assert_eq!(pki.previous_ca().unwrap().as_deref(), Some(cert.as_str()));
        assert!(pki.forget_previous_ca().unwrap());
        assert!(!pki.forget_previous_ca().unwrap());
        assert_eq!(pki.trust_bundle().unwrap().unwrap(), gen3.cert_pem());
    }

    #[test]
    fn imported_and_reissued_leaves() {
        let d = tempfile::tempdir().unwrap();
        let pki = Pki::open(d.path());
        let (cert, key) = other_ca();
        let ca = pki.import_ca(&cert, &key).unwrap();
        // A certificate the organisation issued from the same CA.
        let issued = {
            let d = tempfile::tempdir().unwrap();
            let p = Pki::open(d.path());
            p.import_ca(&cert, &key).unwrap();
            let l = p
                .ensure_leaf(
                    &ca,
                    "x",
                    &LeafOptions::new("registry.corp", Usage::ServerAuth).dns("registry.corp"),
                )
                .unwrap();
            (l.cert_pem().to_owned(), l.key_pem().to_owned())
        };
        let l = pki
            .import_leaf(&ca, "registry", &issued.0, &issued.1)
            .unwrap();
        assert_eq!(*l.status(), LeafStatus::Issued(IssueReason::Imported));
        let l = pki
            .import_leaf(&ca, "registry", &issued.0, &issued.1)
            .unwrap();
        assert_eq!(*l.status(), LeafStatus::Reused);

        let (_, wrong_key) = other_ca();
        assert!(matches!(
            pki.import_leaf(&ca, "registry", &issued.0, &wrong_key),
            Err(PkiError::LeafImport { .. })
        ));
        let (foreign_cert, foreign_key) = other_ca();
        assert!(
            pki.import_leaf(&ca, "r2", &foreign_cert, &foreign_key)
                .is_err()
        );

        assert_eq!(pki.reissue_leaves().unwrap(), ["registry"]);
        assert!(!d.path().join("registry").join(TLS_CERT).exists());
        assert!(d.path().join("registry").join(CA_CERT).exists());
    }
}

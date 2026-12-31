// SPDX-License-Identifier: Apache-2.0
//! Bring-your-own CA and certificates, CA rotation with a trust overlap,
//! and listing what the store holds.
//!
//! A rotation keeps the generation before it under `previous/`:
//!
//! ```text
//! ca/ca.crt, ca/ca.key        the CA issuing certificates now
//! <name>/tls.crt, tls.key     a bundle, replaced in place when reissued
//! previous/ca/ca.crt          the CA before the rotation, still trusted
//! previous/<name>/tls.crt     each bundle as it was when the rotation began
//! ```
//!
//! Nothing is deleted when a rotation begins: running services keep their
//! files. [`Pki::ensure_leaf`] and [`Pki::ensure_intermediate`] reissue a
//! bundle that predates the rotation (atomically, file by file) when its
//! consumer is next deployed. [`Pki::finish_rotation`] then drops
//! `previous/`, and with it the trust in the previous CA.
//!
//! A new CA is first written beside the old one (`ca/ca.key.new`, then
//! `ca/ca.crt.new`). It replaces the old one, key first, once both files are
//! complete and `previous/` exists. Interrupted before that, nothing changed;
//! interrupted later, the next [`Pki::rotate_ca_to`] or
//! [`Pki::finish_rotation`] completes the replacement.

use std::path::PathBuf;

use super::{
    BundlePaths, CA_CERT, CA_DIR, CA_KEY, Ca, IssueReason, Leaf, LeafStatus, MODE_PUBLIC,
    MODE_SECRET, Pki, TLS_CERT, check_ca_cert, make_private_dir, read_bundle, read_optional,
    sync_dir, write,
};
use crate::cert::{self, CertInfo};
use crate::error::{PkiError, Result, io_err};
use crate::options::CaOptions;
use rcgen::KeyPair;
use time::OffsetDateTime;

/// Directory below the PKI root holding the generation before a rotation.
pub const PREVIOUS_DIR: &str = "previous";
/// A new CA waiting to replace the current one (see the module docs).
const CA_CERT_NEW: &str = "ca.crt.new";
const CA_KEY_NEW: &str = "ca.key.new";

/// Which generation of the store a certificate belongs to, or was signed by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Generation {
    /// In use now.
    Current,
    /// Kept from before the rotation in progress.
    Previous,
}

/// One certificate of the store, for listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredCert {
    /// `ca` or the bundle name.
    pub name: String,
    pub generation: Generation,
    pub path: PathBuf,
    pub info: CertInfo,
    /// The store's CA that signed it; `None` for the CAs themselves and
    /// for certificates neither CA signed.
    pub signed_by: Option<Generation>,
}

impl Pki {
    /// Import the organisation's CA (`cert_pem` with `key_pem`).
    ///
    /// It must be a CA allowed to sign certificates, match its key and be
    /// valid now (an intermediate of another root is fine; the file may
    /// carry that root after it). With a CA already in the store, the same
    /// certificate is a no-op; a different one is [`PkiError::CaDiffers`]:
    /// replacing it is [`Pki::rotate_ca_to`].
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

    /// Begin a rotation that replaces the CA with `import` (certificate and
    /// key PEM) or, without it, a newly generated one.
    ///
    /// The current CA certificate and every bundle certificate are kept
    /// under [`PREVIOUS_DIR`]; the previous CA stays in
    /// [`Pki::trust_bundle`] until [`Pki::finish_rotation`]. Bundles are
    /// left in place: each is reissued from the new CA by its next
    /// [`Pki::ensure_leaf`] / [`Pki::ensure_intermediate`]. Refused with
    /// [`PkiError::RotationInProgress`] while a rotation is in progress.
    /// A CA that no longer loads (damaged or expired) is replaced too, even
    /// during a rotation. Its certificate is kept, and so trusted, when only
    /// the key is damaged; otherwise [`Pki::previous_ca`] lacks it.
    ///
    /// Completes a replacement that was interrupted, and returns that CA
    /// (unless `import` is another one).
    pub fn rotate_ca_to(&self, opts: &CaOptions, import: Option<(&str, &str)>) -> Result<Ca> {
        if let Some(ca) = self.complete_replacement()?
            && import.is_none_or(|(cert, _)| same_cert(ca.cert_pem(), cert))
        {
            return Ok(ca);
        }
        let old = match self.load_ca() {
            Ok(old) => {
                self.refuse_if_rotating()?;
                old
            }
            // It may be fine: do not replace what cannot be read.
            Err(e @ PkiError::Io { .. }) => return Err(e),
            Err(e) => {
                tracing::warn!(error = %e, "replacing a CA that does not load");
                None
            }
        };
        if let (Some(old), Some((cert, _))) = (&old, import)
            && same_cert(old.cert_pem(), cert)
        {
            return Err(PkiError::InvalidOptions(
                "the CA to rotate to is the current one".into(),
            ));
        }
        let now = OffsetDateTime::now_utc();
        if let Some((cert, key)) = import {
            // Validate before touching anything.
            Ca::from_parts(
                cert.to_owned(),
                key.to_owned(),
                CA_CERT.into(),
                CA_KEY.into(),
                now,
            )
            .map_err(|e| PkiError::NewCa {
                reason: e.to_string(),
            })?;
        }
        tracing::warn!(dir = %self.ca_dir().display(), "rotating the workspace CA");
        let staged = if let Some((cert, key)) = import {
            self.stage_ca(cert, key)
        } else {
            opts.validate()?;
            let new = cert::new_ca(opts, now)?;
            self.stage_ca(&new.cert_pem, &new.key_pem)
        };
        let begun = staged.and_then(|()| {
            if !self.rotating() {
                self.snapshot(old.as_ref().map(Ca::cert_pem))?;
            }
            Ok(())
        });
        if let Err(e) = begun {
            // Nothing changed: leave no new CA behind.
            let _ = self.discard_staged_ca();
            return Err(e);
        }
        self.complete_replacement()?
            .ok_or_else(|| PkiError::CaIncomplete {
                dir: self.ca_dir(),
                missing: CA_CERT_NEW,
            })
    }

    /// Write a new CA beside the current one, the certificate last: with it
    /// the pair is complete.
    fn stage_ca(&self, cert_pem: &str, key_pem: &str) -> Result<()> {
        let dir = self.ca_dir();
        make_private_dir(self.root())?;
        make_private_dir(&dir)?;
        self.discard_staged_ca()?;
        write(&dir.join(CA_KEY_NEW), key_pem, MODE_SECRET)?;
        write(&dir.join(CA_CERT_NEW), cert_pem, MODE_PUBLIC)?;
        sync_dir(&dir)
    }

    /// Delete a new CA that did not replace the current one.
    fn discard_staged_ca(&self) -> Result<()> {
        for name in [CA_CERT_NEW, CA_KEY_NEW] {
            let path = self.ca_dir().join(name);
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(io_err(path)(e));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Finish an interrupted replacement of the CA: put the new CA beside the
    /// current one in its place, when a rotation has begun; `None` without a
    /// usable one. The current certificate is
    /// kept under [`PREVIOUS_DIR`] first, unless it cannot be trusted any
    /// more. Can be repeated after an interruption at any point.
    pub fn complete_replacement(&self) -> Result<Option<Ca>> {
        let dir = self.ca_dir();
        let (cert_path, key_path) = (dir.join(CA_CERT), dir.join(CA_KEY));
        let (cert_new, key_new) = (dir.join(CA_CERT_NEW), dir.join(CA_KEY_NEW));
        let Some(cert) = read_optional(&cert_new)?.filter(|_| self.rotating()) else {
            return Ok(None);
        };
        // Without a new key file, the key is already in place.
        let staged_key = read_optional(&key_new)?;
        let rename_key = staged_key.is_some();
        let Some(key) = staged_key.map_or_else(|| read_optional(&key_path), |k| Ok(Some(k)))?
        else {
            return Ok(None);
        };
        let now = OffsetDateTime::now_utc();
        let ca = match Ca::from_parts(cert, key, cert_path.clone(), key_path.clone(), now) {
            Ok(ca) => ca,
            Err(e) => {
                tracing::warn!(error = %e, "ignoring an unusable new CA");
                return Ok(None);
            }
        };
        if let Some(old) = read_optional(&cert_path)?
            && check_ca_cert(&old, &cert_path, now).is_ok()
        {
            let mut kept = self.previous_ca()?.unwrap_or_default();
            if !kept.contains(old.trim()) {
                if !kept.is_empty() && !kept.ends_with('\n') {
                    kept.push('\n');
                }
                kept.push_str(&old);
                let previous = self.previous_dir().join(CA_DIR);
                make_private_dir(&previous)?;
                write(&previous.join(CA_CERT), &kept, MODE_PUBLIC)?;
                sync_dir(&previous)?;
            }
        }
        if rename_key {
            std::fs::rename(&key_new, &key_path).map_err(io_err(&key_path))?;
        }
        std::fs::rename(&cert_new, &cert_path).map_err(io_err(&cert_path))?;
        sync_dir(&dir)?;
        Ok(Some(ca))
    }

    /// Begin a rotation of the bundles only: the same CA reissues each of
    /// them on its next [`Pki::ensure_leaf`] / [`Pki::ensure_intermediate`].
    /// The certificates as they are now are kept under [`PREVIOUS_DIR`]
    /// until [`Pki::finish_rotation`]. Returns the bundle names.
    pub fn rotate_leaves(&self) -> Result<Vec<String>> {
        self.refuse_if_rotating()?;
        let ca = self.load_ca()?;
        // Left by an interrupted replacement that did not begin.
        self.discard_staged_ca()?;
        self.snapshot(ca.as_ref().map(Ca::cert_pem))
    }

    /// Whether a rotation is in progress.
    pub fn rotating(&self) -> bool {
        self.previous_dir().is_dir()
    }

    /// Bundles not reissued since the rotation in progress began, or since
    /// by another CA than the current one (empty without a rotation).
    pub fn pending(&self) -> Result<Vec<String>> {
        let mut out = Vec::new();
        if !self.rotating() {
            return Ok(out);
        }
        let ca = read_optional(&self.ca_dir().join(CA_CERT))?.unwrap_or_default();
        for name in self.bundle_names()? {
            let current = read_optional(&self.root().join(&name).join(TLS_CERT))?;
            if current.is_some_and(|c| {
                self.not_rotating(&name, &c).is_err() || !cert::signed_by_any(&c, &ca)
            }) {
                out.push(name);
            }
        }
        Ok(out)
    }

    /// End the rotation in progress: delete [`PREVIOUS_DIR`], so that the
    /// previous CA is no longer trusted. Refused with
    /// [`PkiError::RotationUnfinished`] while a bundle is signed by no
    /// certificate of the current CA file, unless `force`. Returns whether a
    /// rotation was in progress.
    pub fn finish_rotation(&self, force: bool) -> Result<bool> {
        if !self.rotating() {
            return Ok(false);
        }
        self.complete_replacement()?;
        if !force && let Some(ca) = self.load_ca()? {
            let mut stale = Vec::new();
            for name in self.bundle_names()? {
                let path = self.root().join(&name).join(TLS_CERT);
                if let Some(pem) = read_optional(&path)?
                    && !cert::signed_by_any(&pem, ca.cert_pem())
                {
                    stale.push(name);
                }
            }
            if !stale.is_empty() {
                return Err(PkiError::RotationUnfinished { bundles: stale });
            }
        }
        let dir = self.previous_dir();
        std::fs::remove_dir_all(&dir).map_err(io_err(&dir))?;
        tracing::info!("rotation finished; the previous CA is no longer trusted");
        Ok(true)
    }

    /// The CA certificate kept by the rotation in progress, if any.
    pub fn previous_ca(&self) -> Result<Option<String>> {
        read_optional(&self.previous_dir().join(CA_DIR).join(CA_CERT))
    }

    /// PEM bundle clients should trust: the current CA, then every other one
    /// kept by the rotation in progress. `None` before a CA exists.
    pub fn trust_bundle(&self) -> Result<Option<String>> {
        let Some(ca) = self.load_ca()? else {
            return Ok(None);
        };
        let mut out = ca.cert_pem().to_owned();
        for prev in cert::pem_blocks(&self.previous_ca()?.unwrap_or_default()) {
            if cert::pem_blocks(&out).iter().any(|c| same_cert(c, &prev)) {
                continue;
            }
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
        if !cert::verifies(&x509, &ca_x509) {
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
        self.write_imported(ca, name, cert_pem, key_pem)
    }

    /// Use an intermediate CA the organisation issued as bundle `name`
    /// (for an issuer in a cluster). Its key must match and
    /// [`crate::chain_to_ca`] must accept it against `ca`. `cert_pem` may
    /// carry the certificates linking it to the CA after it. Unchanged
    /// files are reused ([`LeafStatus::Reused`]).
    pub fn import_intermediate(
        &self,
        ca: &Ca,
        name: &str,
        cert_pem: &str,
        key_pem: &str,
    ) -> Result<Leaf> {
        let bad = |reason: String| PkiError::IssuerImport {
            name: name.to_owned(),
            reason,
        };
        let der = cert::pem_to_der(cert_pem).map_err(bad)?;
        let x509 = cert::parse_der(&der).map_err(bad)?;
        let key = KeyPair::from_pem(key_pem).map_err(|e| bad(e.to_string()))?;
        if !cert::key_matches(&key, &x509) {
            return Err(bad("the key does not match the certificate".into()));
        }
        let now = OffsetDateTime::now_utc();
        cert::chain_at(ca.cert_pem(), cert_pem, now).map_err(bad)?;
        let not_after = cert::to_datetime(x509.validity().not_after);
        if not_after - now < time::Duration::days(30) {
            tracing::warn!(bundle = name, %not_after, "the issuer certificate expires within 30 days");
        }
        drop(x509);
        self.write_imported(ca, name, cert_pem, key_pem)
    }

    /// Every certificate in the store: the CA and the bundles by name,
    /// then, during a rotation, the previous generation the same way.
    pub fn list(&self) -> Result<Vec<StoredCert>> {
        let current = read_optional(&self.ca_dir().join(CA_CERT))?;
        let previous = self.previous_ca()?;
        let signer = |pem: &str| match (&current, &previous) {
            (Some(c), _) if cert::signed_by_any(pem, c) => Some(Generation::Current),
            (_, Some(p)) if cert::signed_by_any(pem, p) => Some(Generation::Previous),
            _ => None,
        };
        let mut out = Vec::new();
        let mut push = |name: &str, generation, path: PathBuf, is_store_ca: bool| -> Result<()> {
            if let Some(pem) = read_optional(&path)? {
                let info = CertInfo::from_pem(&pem)?;
                out.push(StoredCert {
                    name: name.to_owned(),
                    generation,
                    path,
                    info,
                    signed_by: if is_store_ca { None } else { signer(&pem) },
                });
            }
            Ok(())
        };
        for (generation, root) in [
            (Generation::Current, self.root().to_owned()),
            (Generation::Previous, self.previous_dir()),
        ] {
            push(CA_DIR, generation, root.join(CA_DIR).join(CA_CERT), true)?;
            for name in names_in(&root)? {
                push(&name, generation, root.join(&name).join(TLS_CERT), false)?;
            }
        }
        Ok(out)
    }

    pub(super) fn previous_dir(&self) -> PathBuf {
        self.root().join(PREVIOUS_DIR)
    }

    /// `Err(Rotated)` when bundle `name` still holds `cert_pem`, the
    /// certificate it had when the rotation in progress began.
    pub(super) fn not_rotating(&self, name: &str, cert_pem: &str) -> Result<(), IssueReason> {
        let kept = self.previous_dir().join(name).join(TLS_CERT);
        match std::fs::read_to_string(kept) {
            Ok(old) if same_cert(&old, cert_pem) => Err(IssueReason::Rotated),
            _ => Ok(()),
        }
    }

    fn refuse_if_rotating(&self) -> Result<()> {
        if self.rotating() {
            return Err(PkiError::RotationInProgress {
                dir: self.previous_dir(),
            });
        }
        Ok(())
    }

    /// Copy `ca_pem` and every bundle certificate under [`PREVIOUS_DIR`]
    /// (built aside, then renamed into place). Returns the bundle names.
    fn snapshot(&self, ca_pem: Option<&str>) -> Result<Vec<String>> {
        make_private_dir(self.root())?;
        let tmp = self.root().join(".previous.tmp");
        if tmp.exists() {
            std::fs::remove_dir_all(&tmp).map_err(io_err(&tmp))?;
        }
        make_private_dir(&tmp)?;
        if let Some(ca) = ca_pem {
            make_private_dir(&tmp.join(CA_DIR))?;
            write(&tmp.join(CA_DIR).join(CA_CERT), ca, MODE_PUBLIC)?;
        }
        let mut names = Vec::new();
        for name in self.bundle_names()? {
            if let Some(pem) = read_optional(&self.root().join(&name).join(TLS_CERT))? {
                make_private_dir(&tmp.join(&name))?;
                write(&tmp.join(&name).join(TLS_CERT), &pem, MODE_PUBLIC)?;
                names.push(name);
            }
        }
        let dir = self.previous_dir();
        std::fs::rename(&tmp, &dir).map_err(io_err(&dir))?;
        sync_dir(self.root())?;
        Ok(names)
    }

    fn bundle_names(&self) -> Result<Vec<String>> {
        names_in(self.root())
    }

    /// Write an imported bundle unless it is unchanged.
    fn write_imported(&self, ca: &Ca, name: &str, cert_pem: &str, key_pem: &str) -> Result<Leaf> {
        let dir = self.bundle_dir(name)?;
        let paths = BundlePaths::new(&dir);
        let unchanged = read_bundle(&paths)?
            .is_some_and(|(c, k)| c.trim() == cert_pem.trim() && k.trim() == key_pem.trim());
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

impl Ca {
    /// The chain an issuer holding the intermediate `int_pem` presents:
    /// see [`crate::chain_to_ca`].
    pub fn chain_for(&self, int_pem: &str) -> Result<String> {
        cert::chain_to_ca(self.cert_pem(), int_pem).map_err(|reason| PkiError::IssuerImport {
            name: "intermediate".into(),
            reason,
        })
    }

    /// `pathLenConstraint` of the CA, `None` when unconstrained.
    pub fn path_len(&self) -> Option<u32> {
        self.path_len
    }
}

/// Bundle directories directly below `root`, sorted.
fn names_in(root: &std::path::Path) -> Result<Vec<String>> {
    let entries = match std::fs::read_dir(root) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io_err(root)(e)),
    };
    let mut names = Vec::new();
    for e in entries {
        let e = e.map_err(io_err(root))?;
        let name = e.file_name().to_string_lossy().into_owned();
        if e.path().is_dir() && super::check_bundle_name(&name).is_ok() {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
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

    fn names(pki: &Pki) -> Vec<(String, Generation, Option<Generation>)> {
        pki.list()
            .unwrap()
            .into_iter()
            .map(|c| (c.name, c.generation, c.signed_by))
            .collect()
    }

    fn registry_opts() -> LeafOptions {
        LeafOptions::new("registry", Usage::ServerAuth).dns("localhost")
    }

    #[test]
    fn ca_rotation_keeps_leaves_until_reissued_then_finishes() {
        use Generation::{Current, Previous};
        let d = tempfile::tempdir().unwrap();
        let pki = Pki::open(d.path());
        let old = pki.ensure_ca(&CaOptions::default()).unwrap();
        let before = pki.ensure_leaf(&old, "registry", &registry_opts()).unwrap();
        pki.ensure_leaf(&old, "ironic", &registry_opts()).unwrap();
        assert!(!pki.rotating());

        // Rotate: nothing is deleted, the old generation is kept aside.
        let (cert, key) = other_ca();
        let new = pki
            .rotate_ca_to(&CaOptions::default(), Some((&cert, &key)))
            .unwrap();
        assert!(pki.rotating());
        assert_eq!(new.cert_pem(), cert);
        assert_eq!(
            std::fs::read_to_string(before.cert_path()).unwrap(),
            before.cert_pem(),
            "leaves stay in place for running services"
        );
        assert!(before.key_path().exists());
        assert_eq!(pki.previous_ca().unwrap().as_deref(), Some(old.cert_pem()));
        let bundle = pki.trust_bundle().unwrap().unwrap();
        assert!(bundle.starts_with(&cert) && bundle.ends_with(old.cert_pem()));
        assert_eq!(pki.pending().unwrap(), ["ironic", "registry"]);
        assert_eq!(
            names(&pki),
            [
                ("ca".into(), Current, None),
                ("ironic".into(), Current, Some(Previous)),
                ("registry".into(), Current, Some(Previous)),
                ("ca".into(), Previous, None),
                ("ironic".into(), Previous, Some(Previous)),
                ("registry".into(), Previous, Some(Previous)),
            ]
        );

        // Rotating again is refused while this one is in progress.
        assert!(matches!(
            pki.rotate_ca_to(&CaOptions::default(), None),
            Err(PkiError::RotationInProgress { .. })
        ));
        assert!(matches!(
            pki.rotate_leaves(),
            Err(PkiError::RotationInProgress { .. })
        ));

        // The consumer is redeployed: reissued in place from the new CA.
        let leaf = pki.ensure_leaf(&new, "registry", &registry_opts()).unwrap();
        assert_eq!(
            *leaf.status(),
            LeafStatus::Issued(IssueReason::NotSignedByCa)
        );
        assert_eq!(
            std::fs::read_to_string(leaf.cert_path()).unwrap(),
            leaf.cert_pem()
        );
        assert_eq!(pki.pending().unwrap(), ["ironic"]);
        assert_eq!(names(&pki)[2], ("registry".into(), Current, Some(Current)));
        assert_eq!(
            names(&pki)[5],
            ("registry".into(), Previous, Some(Previous))
        );

        // Finishing is refused while a leaf still needs the previous CA.
        match pki.finish_rotation(false) {
            Err(PkiError::RotationUnfinished { bundles }) => assert_eq!(bundles, ["ironic"]),
            other => panic!("{other:?}"),
        }
        assert!(pki.rotating());
        pki.ensure_leaf(&new, "ironic", &registry_opts()).unwrap();
        assert!(pki.finish_rotation(false).unwrap());
        assert!(!pki.rotating());
        assert!(!d.path().join(PREVIOUS_DIR).exists());
        assert_eq!(pki.trust_bundle().unwrap().unwrap(), cert);
        assert_eq!(names(&pki).len(), 3);
        // Finishing without a rotation is a no-op.
        assert!(!pki.finish_rotation(false).unwrap());

        // The same CA again is refused; a generated one is fine.
        assert!(
            pki.rotate_ca_to(&CaOptions::default(), Some((&cert, &key)))
                .is_err()
        );
        assert!(!pki.rotating(), "a refused rotation leaves nothing behind");
        let gen3 = pki.rotate_ca(&CaOptions::default()).unwrap();
        assert_eq!(pki.previous_ca().unwrap().as_deref(), Some(cert.as_str()));
        // Forced: the stale leaves are left to their next deployment.
        assert!(matches!(
            pki.finish_rotation(false),
            Err(PkiError::RotationUnfinished { .. })
        ));
        assert!(pki.finish_rotation(true).unwrap());
        assert_eq!(pki.trust_bundle().unwrap().unwrap(), gen3.cert_pem());
    }

    #[test]
    fn leaf_rotation_reissues_on_next_use() {
        let d = tempfile::tempdir().unwrap();
        let pki = Pki::open(d.path());
        let ca = pki.ensure_ca(&CaOptions::default()).unwrap();
        let first = pki.ensure_leaf(&ca, "registry", &registry_opts()).unwrap();
        let opts = CaOptions {
            common_name: "issuer".into(),
            ..CaOptions::default()
        };
        let int = pki
            .ensure_intermediate(&ca, "cluster-issuer", &opts)
            .unwrap();
        assert_eq!(pki.rotate_leaves().unwrap(), ["cluster-issuer", "registry"]);
        assert_eq!(
            std::fs::read_to_string(first.cert_path()).unwrap(),
            first.cert_pem(),
            "nothing deleted"
        );
        // Same CA: trusted once.
        assert_eq!(pki.trust_bundle().unwrap().unwrap(), ca.cert_pem());
        let again = pki.ensure_leaf(&ca, "registry", &registry_opts()).unwrap();
        assert_eq!(*again.status(), LeafStatus::Issued(IssueReason::Rotated));
        let reused = pki.ensure_leaf(&ca, "registry", &registry_opts()).unwrap();
        assert_eq!(*reused.status(), LeafStatus::Reused);
        let int2 = pki
            .ensure_intermediate(&ca, "cluster-issuer", &opts)
            .unwrap();
        assert_eq!(*int2.status(), LeafStatus::Issued(IssueReason::Rotated));
        assert_ne!(int2.cert_pem(), int.cert_pem());
        assert!(pki.pending().unwrap().is_empty());
        assert!(pki.finish_rotation(false).unwrap());
    }

    #[test]
    fn rotation_after_ca_rotation_reissues_the_intermediate() {
        let d = tempfile::tempdir().unwrap();
        let pki = Pki::open(d.path());
        let ca = pki.ensure_ca(&CaOptions::default()).unwrap();
        let opts = CaOptions {
            common_name: "issuer".into(),
            ..CaOptions::default()
        };
        pki.ensure_intermediate(&ca, "cluster-issuer", &opts)
            .unwrap();
        let new = pki.rotate_ca(&CaOptions::default()).unwrap();
        assert_eq!(pki.pending().unwrap(), ["cluster-issuer"]);
        let int = pki
            .ensure_intermediate(&new, "cluster-issuer", &opts)
            .unwrap();
        assert_eq!(
            *int.status(),
            LeafStatus::Issued(IssueReason::NotSignedByCa)
        );
        assert!(crate::is_signed_by(int.cert_pem(), new.cert_pem()));
        assert!(pki.finish_rotation(false).unwrap());
    }

    /// `(cert, key)` of a CA signed by `parent` (self-signed without one).
    fn make_ca(cn: &str, path_len: u8, parent: Option<&(String, String)>) -> (String, String) {
        let key = KeyPair::generate().unwrap();
        let mut p = rcgen::CertificateParams::default();
        p.distinguished_name.push(rcgen::DnType::CommonName, cn);
        p.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Constrained(path_len));
        p.key_usages = vec![
            rcgen::KeyUsagePurpose::KeyCertSign,
            rcgen::KeyUsagePurpose::CrlSign,
        ];
        let cert = match parent {
            None => p.self_signed(&key).unwrap(),
            Some((c, k)) => {
                let issuer =
                    rcgen::Issuer::from_ca_cert_pem(c, KeyPair::from_pem(k).unwrap()).unwrap();
                p.signed_by(&key, &issuer).unwrap()
            }
        };
        (cert.pem(), key.serialize_pem())
    }

    #[test]
    fn issuer_chains() {
        let now = OffsetDateTime::now_utc();
        let root = make_ca("Corp Root", 1, None);
        let site = make_ca("Site CA", 0, Some(&root));
        let int = make_ca("Cluster issuer", 0, Some(&root));
        let under_site = make_ca("Under site", 0, Some(&site));
        let stranger = make_ca("Stranger", 0, None);

        // The site CA allows no intermediates: one issued by it is refused.
        let site_file = format!("{}{}", site.0, root.0);
        let err = cert::chain_at(&site_file, &under_site.0, now).unwrap_err();
        assert!(
            err.contains("Site CA") && err.contains("path length"),
            "{err}"
        );
        // One the root issued chains through the root carried in the CA file.
        let chain = cert::chain_at(&site_file, &int.0, now).unwrap();
        assert_eq!(chain, format!("{}{}", int.0, root.0));
        // Or through the root carried in the issuer file.
        let chain = cert::chain_at(&root.0, &format!("{}{}", int.0, root.0), now).unwrap();
        assert_eq!(chain, format!("{}{}", int.0, root.0));
        // Without the root anywhere it does not chain.
        let err = cert::chain_at(&site.0, &int.0, now).unwrap_err();
        assert!(err.contains("does not chain"), "{err}");
        assert!(cert::chain_at(&site_file, &stranger.0, now).is_err());
        // Not valid now.
        let later = now + time::Duration::days(366 * 5000);
        assert!(cert::chain_at(&site_file, &int.0, later).is_err());

        // A leaf is not an issuer.
        let d = tempfile::tempdir().unwrap();
        let pki = Pki::open(d.path());
        let ca = pki.import_ca(&site_file, &site.1).unwrap();
        assert_eq!(ca.path_len(), Some(0));
        let leaf = pki.ensure_leaf(&ca, "web", &registry_opts()).unwrap();
        let err = cert::chain_at(&site_file, leaf.cert_pem(), now).unwrap_err();
        assert!(err.contains("not a CA"), "{err}");

        // Import: key checked, chain checked, then idempotent.
        assert!(matches!(
            pki.import_intermediate(&ca, "cluster-issuer", &int.0, &root.1),
            Err(PkiError::IssuerImport { .. })
        ));
        assert!(matches!(
            pki.import_intermediate(&ca, "cluster-issuer", &under_site.0, &under_site.1),
            Err(PkiError::IssuerImport { .. })
        ));
        let l = pki
            .import_intermediate(&ca, "cluster-issuer", &int.0, &int.1)
            .unwrap();
        assert_eq!(*l.status(), LeafStatus::Issued(IssueReason::Imported));
        let l = pki
            .import_intermediate(&ca, "cluster-issuer", &int.0, &int.1)
            .unwrap();
        assert_eq!(*l.status(), LeafStatus::Reused);
        assert_eq!(
            ca.chain_for(l.cert_pem()).unwrap(),
            format!("{}{}", int.0, root.0)
        );
        let info = l.info().unwrap();
        assert_eq!(info.path_len, Some(0));
        assert_eq!(
            names(&pki)[1],
            (
                "cluster-issuer".into(),
                Generation::Current,
                Some(Generation::Current)
            ),
            "signed by the root that follows the CA in its file"
        );

        // Rotation to another organisation CA and issuer.
        let root2 = make_ca("Corp Root 2", 1, None);
        let site2 = make_ca("Site CA 2", 0, Some(&root2));
        let int2 = make_ca("Cluster issuer 2", 0, Some(&root2));
        let site2_file = format!("{}{}", site2.0, root2.0);
        let ca2 = pki
            .rotate_ca_to(&CaOptions::default(), Some((&site2_file, &site2.1)))
            .unwrap();
        assert!(matches!(
            pki.finish_rotation(false),
            Err(PkiError::RotationUnfinished { .. })
        ));
        assert!(
            pki.import_intermediate(&ca2, "cluster-issuer", &int.0, &int.1)
                .is_err(),
            "the old issuer does not chain to the new CA"
        );
        pki.import_intermediate(&ca2, "cluster-issuer", &int2.0, &int2.1)
            .unwrap();
        pki.ensure_leaf(&ca2, "web", &registry_opts()).unwrap();
        assert!(pki.finish_rotation(false).unwrap());
    }

    #[test]
    fn imported_leaves() {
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
    }

    /// A workspace with a CA, a registry certificate from it, and the CA.
    fn workspace_with_leaf() -> (tempfile::TempDir, Pki, Ca) {
        let d = tempfile::tempdir().unwrap();
        let pki = Pki::open(d.path());
        let ca = pki.ensure_ca(&CaOptions::default()).unwrap();
        pki.ensure_leaf(&ca, "registry", &registry_opts()).unwrap();
        (d, pki, ca)
    }

    fn expired_ca() -> (String, String) {
        let key = KeyPair::generate().unwrap();
        let mut p = rcgen::CertificateParams::default();
        p.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        p.key_usages = vec![rcgen::KeyUsagePurpose::KeyCertSign];
        p.not_before = OffsetDateTime::now_utc() - time::Duration::days(9);
        p.not_after = OffsetDateTime::now_utc() - time::Duration::days(1);
        (p.self_signed(&key).unwrap().pem(), key.serialize_pem())
    }

    #[test]
    fn a_ca_that_lost_its_key_stays_trusted_during_the_rotation() {
        for damage in ["garbage", "another key", "missing"] {
            let (_d, pki, old) = workspace_with_leaf();
            match damage {
                "garbage" => std::fs::write(old.key_path(), "x").unwrap(),
                "another key" => std::fs::write(old.key_path(), other_ca().1).unwrap(),
                _ => std::fs::remove_file(old.key_path()).unwrap(),
            }
            assert!(pki.load_ca().is_err());
            let new = pki.rotate_ca(&CaOptions::default()).unwrap();
            assert_eq!(
                pki.trust_bundle().unwrap().unwrap(),
                format!("{}{}", new.cert_pem(), old.cert_pem()),
                "{damage}"
            );
            assert!(pki.finish_rotation(false).is_err());
        }
    }

    #[test]
    fn an_unusable_ca_certificate_is_not_kept() {
        let (expired, expired_key) = expired_ca();
        for (cert, key) in [(expired.as_str(), expired_key.as_str()), ("x", "x")] {
            let (_d, pki, old) = workspace_with_leaf();
            std::fs::write(old.cert_path(), cert).unwrap();
            std::fs::write(old.key_path(), key).unwrap();
            let new = pki.rotate_ca(&CaOptions::default()).unwrap();
            assert!(pki.rotating());
            assert_eq!(pki.previous_ca().unwrap(), None);
            assert_eq!(pki.trust_bundle().unwrap().unwrap(), new.cert_pem());
            assert_eq!(pki.pending().unwrap(), ["registry"]);
        }
    }

    #[test]
    fn a_ca_damaged_during_a_rotation_is_replaced_and_both_stay_trusted() {
        let (_d, pki, first) = workspace_with_leaf();
        let second = pki.rotate_ca(&CaOptions::default()).unwrap();
        std::fs::remove_file(second.key_path()).unwrap();
        let third = pki.rotate_ca(&CaOptions::default()).unwrap();
        assert_eq!(
            pki.trust_bundle().unwrap().unwrap(),
            [third.cert_pem(), first.cert_pem(), second.cert_pem()].concat()
        );
    }

    #[test]
    fn a_new_ca_that_cannot_be_used_changes_nothing() {
        let (_d, pki, old) = workspace_with_leaf();
        let (cert, key) = expired_ca();
        let e = pki
            .rotate_ca_to(&CaOptions::default(), Some((&cert, &key)))
            .unwrap_err();
        assert!(matches!(e, PkiError::NewCa { .. }), "{e:?}");
        assert!(!pki.rotating());
        assert_eq!(pki.load_ca().unwrap().unwrap().key_pem(), old.key_pem());
    }

    /// Every state an interrupted replacement can leave, in order.
    #[test]
    fn an_interrupted_replacement_is_finished_or_undone() {
        use std::os::unix::fs::PermissionsExt;
        let (cert, key) = other_ca();
        for step in 0..=3 {
            let (_d, pki, old) = workspace_with_leaf();
            pki.stage_ca(&cert, &key).unwrap();
            let staged_key = pki.ca_dir().join(CA_KEY_NEW);
            let mode = std::fs::metadata(&staged_key).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            match step {
                // Only the key of the new pair was written.
                0 => std::fs::remove_file(pki.ca_dir().join(CA_CERT_NEW)).unwrap(),
                // The pair is complete, the rotation did not begin.
                1 => {}
                // It began.
                2 => drop(pki.snapshot(Some(old.cert_pem())).unwrap()),
                // The new key is in place, the new certificate is not.
                _ => {
                    pki.snapshot(Some(old.cert_pem())).unwrap();
                    std::fs::rename(&staged_key, old.key_path()).unwrap();
                    assert!(matches!(pki.load_ca(), Err(PkiError::CaKeyMismatch { .. })));
                }
            }
            if step < 3 {
                assert_eq!(pki.load_ca().unwrap().unwrap().key_pem(), old.key_pem());
            }
            if step == 2 {
                // Finishing must not drop the old CA: the new one comes first.
                assert!(matches!(
                    pki.finish_rotation(false),
                    Err(PkiError::RotationUnfinished { .. })
                ));
            } else {
                let new = pki.rotate_ca(&CaOptions::default()).unwrap();
                assert_eq!(new.cert_pem() == cert, step == 3, "step {step}");
            }
            let new = pki.load_ca().unwrap().unwrap();
            assert_ne!(new.cert_pem(), old.cert_pem());
            assert_eq!(
                pki.trust_bundle().unwrap().unwrap(),
                format!("{}{}", new.cert_pem(), old.cert_pem()),
                "step {step}"
            );
            let mode = std::fs::metadata(new.key_path())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
            assert_eq!(std::fs::read_dir(pki.ca_dir()).unwrap().count(), 2);
        }
    }

    #[test]
    fn a_leftover_new_ca_is_not_taken_up_by_a_later_rotation_of_leaves() {
        let (_d, pki, ca) = workspace_with_leaf();
        let (cert, key) = other_ca();
        pki.stage_ca(&cert, &key).unwrap();
        pki.rotate_leaves().unwrap();
        pki.ensure_leaf(&ca, "registry", &registry_opts()).unwrap();
        assert!(pki.finish_rotation(false).unwrap());
        assert_eq!(pki.trust_bundle().unwrap().unwrap(), ca.cert_pem());
    }

    #[test]
    fn every_kept_ca_is_trusted_also_after_going_back_to_the_first() {
        let (_d, pki, a) = workspace_with_leaf();
        let (a_cert, a_key) = (a.cert_pem().to_owned(), a.key_pem().to_owned());
        let b = pki.rotate_ca(&CaOptions::default()).unwrap();
        std::fs::remove_file(b.key_path()).unwrap();
        pki.rotate_ca_to(&CaOptions::default(), Some((&a_cert, &a_key)))
            .unwrap();
        assert_eq!(
            pki.trust_bundle().unwrap().unwrap(),
            format!("{a_cert}{}", b.cert_pem())
        );
    }

    #[test]
    fn a_bundle_reissued_by_the_old_ca_during_a_rotation_is_pending() {
        let (_d, pki, old) = workspace_with_leaf();
        let (cert, key) = other_ca();
        // Interrupted when the rotation had begun, then `kiti init`.
        pki.stage_ca(&cert, &key).unwrap();
        pki.snapshot(Some(old.cert_pem())).unwrap();
        pki.ensure_leaf(&old, "registry", &registry_opts()).unwrap();
        assert!(pki.pending().unwrap().is_empty());
        let new = pki.rotate_ca(&CaOptions::default()).unwrap();
        assert_eq!(pki.pending().unwrap(), ["registry"]);
        pki.ensure_leaf(&new, "registry", &registry_opts()).unwrap();
        assert!(pki.pending().unwrap().is_empty());
    }
}

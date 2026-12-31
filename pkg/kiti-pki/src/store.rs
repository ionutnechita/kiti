// SPDX-License-Identifier: Apache-2.0
//! On-disk PKI store: the workspace CA and named leaf bundles.

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kiti_core::Workspace;
use kiti_core::fs::{MODE_DIR_PRIVATE, MODE_PUBLIC, MODE_SECRET, ensure_dir, write_atomic};
use rcgen::{Issuer, KeyPair};
use rustls_pki_types::CertificateDer;
use time::OffsetDateTime;

use crate::cert::{self, CertInfo};
use crate::error::{PkiError, Result, io_err};
use crate::options::{CaOptions, DEFAULT_RENEW_BEFORE, KeyAlgorithm, LeafOptions, Sans, Usage};

/// Directory of the CA below the PKI root; reserved as a bundle name.
pub const CA_DIR: &str = "ca";
/// CA certificate file name.
pub const CA_CERT: &str = "ca.crt";
/// CA private key file name.
pub const CA_KEY: &str = "ca.key";
/// Leaf certificate file name inside a bundle.
pub const TLS_CERT: &str = "tls.crt";
/// Leaf private key file name inside a bundle.
pub const TLS_KEY: &str = "tls.key";

/// The PKI store of one workspace.
///
/// Layout: `<root>/ca/{ca.crt,ca.key}` and `<root>/<name>/{tls.crt,tls.key,ca.crt}`;
/// during a rotation `<root>/previous/` keeps the certificates as they
/// were before it. Keys are written with mode `0600`, directories with `0700`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pki {
    root: PathBuf,
}

impl Pki {
    /// A store rooted at `root`. No I/O happens until a method needs it.
    pub fn open(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The store of `workspace` ([`Workspace::pki_dir`]).
    pub fn for_workspace(workspace: &Workspace) -> Self {
        Self::open(workspace.pki_dir())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn ca_dir(&self) -> PathBuf {
        self.root.join(CA_DIR)
    }

    /// Directory of the leaf bundle `name`, after validating the name.
    pub fn bundle_dir(&self, name: &str) -> Result<PathBuf> {
        check_bundle_name(name)?;
        Ok(self.root.join(name))
    }

    /// Load the CA, or create it if neither file exists.
    ///
    /// An existing CA that is incomplete, unparsable, mismatched with its key
    /// or expired is an error: replacing it would invalidate every issued
    /// certificate, so that only happens through [`Pki::rotate_ca`].
    /// `opts` only matter when the CA is created.
    pub fn ensure_ca(&self, opts: &CaOptions) -> Result<Ca> {
        if let Some(ca) = self.load_ca()? {
            return Ok(ca);
        }
        tracing::info!(dir = %self.ca_dir().display(), "creating workspace CA");
        self.write_ca(opts)
    }

    /// Load the existing CA, `None` if it does not exist yet.
    pub fn load_ca(&self) -> Result<Option<Ca>> {
        let dir = self.ca_dir();
        let cert_path = dir.join(CA_CERT);
        let key_path = dir.join(CA_KEY);
        let cert_pem = read_optional(&cert_path)?;
        let key_pem = read_optional(&key_path)?;
        let (cert_pem, key_pem) = match (cert_pem, key_pem) {
            (None, None) => return Ok(None),
            (Some(_), None) => {
                return Err(PkiError::CaIncomplete {
                    dir,
                    missing: CA_KEY,
                });
            }
            (None, Some(_)) => {
                return Err(PkiError::CaIncomplete {
                    dir,
                    missing: CA_CERT,
                });
            }
            (Some(c), Some(k)) => (c, k),
        };
        warn_if_exposed(&key_path);
        Ca::from_parts(
            cert_pem,
            key_pem,
            cert_path,
            key_path,
            OffsetDateTime::now_utc(),
        )
        .map(Some)
    }

    /// Replace the CA with a newly generated one: [`Pki::rotate_ca_to`]
    /// without an imported CA.
    pub fn rotate_ca(&self, opts: &CaOptions) -> Result<Ca> {
        self.rotate_ca_to(opts, None)
    }

    fn write_ca(&self, opts: &CaOptions) -> Result<Ca> {
        opts.validate()?;
        let now = OffsetDateTime::now_utc();
        let generated = cert::new_ca(opts, now)?;
        let dir = self.ca_dir();
        make_private_dir(&self.root)?;
        make_private_dir(&dir)?;
        let cert_path = dir.join(CA_CERT);
        let key_path = dir.join(CA_KEY);
        write(&key_path, &generated.key_pem, MODE_SECRET)?;
        write(&cert_path, &generated.cert_pem, MODE_PUBLIC)?;
        Ca::from_parts(
            generated.cert_pem,
            generated.key_pem,
            cert_path,
            key_path,
            now,
        )
    }

    /// Return the leaf bundle `name`, reusing it when it still fits `opts`.
    ///
    /// The existing bundle is reused only if it parses, its key matches, it
    /// was signed by `ca`, its SANs include every requested one, its subject,
    /// usage and key algorithm match, and more than the renewal threshold of
    /// validity remains. Otherwise a new key and certificate are issued;
    /// [`Leaf::status`] says which happened and why.
    pub fn ensure_leaf(&self, ca: &Ca, name: &str, opts: &LeafOptions) -> Result<Leaf> {
        let dir = self.bundle_dir(name)?;
        let sans = opts.validate()?;
        let now = OffsetDateTime::now_utc();
        let paths = BundlePaths::new(&dir);

        let reason = match read_bundle(&paths)? {
            None => IssueReason::Missing,
            Some((cert_pem, key_pem)) => {
                match check_leaf(ca, opts, &sans, &cert_pem, &key_pem, now)
                    .and_then(|()| self.not_rotating(name, &cert_pem))
                {
                    Ok(()) => {
                        tracing::debug!(bundle = name, "reusing certificate");
                        if read_optional(&paths.ca)?.as_deref() != Some(ca.cert_pem()) {
                            write(&paths.ca, ca.cert_pem(), MODE_PUBLIC)?;
                        }
                        return Leaf::new(name, cert_pem, key_pem, paths, LeafStatus::Reused);
                    }
                    Err(reason) => reason,
                }
            }
        };

        tracing::info!(bundle = name, %reason, "issuing certificate");
        let alg = ca.algorithm_for(opts.algorithm);
        let generated = cert::new_leaf(&ca.issuer, ca.not_after, opts, alg, &sans, now)?;
        make_private_dir(&self.root)?;
        make_private_dir(&dir)?;
        write(&paths.key, &generated.key_pem, MODE_SECRET)?;
        write(&paths.cert, &generated.cert_pem, MODE_PUBLIC)?;
        write(&paths.ca, ca.cert_pem(), MODE_PUBLIC)?;
        let status = LeafStatus::Issued(reason);
        Leaf::new(name, generated.cert_pem, generated.key_pem, paths, status)
    }

    /// Return the intermediate CA bundle `name` signed by `ca`, for an
    /// issuer that must not hold the workspace CA key (cert-manager in a
    /// cluster). Same layout and reuse rules as [`Pki::ensure_leaf`]: reused
    /// while its key matches, it was signed by `ca`, its subject and key
    /// algorithm match `opts` and more than the renewal threshold remains.
    /// `ca` must allow intermediates (path length 1 or more).
    pub fn ensure_intermediate(&self, ca: &Ca, name: &str, opts: &CaOptions) -> Result<Leaf> {
        let dir = self.bundle_dir(name)?;
        opts.validate()?;
        if ca.path_len == Some(0) {
            return Err(PkiError::CaPathLen {
                path: ca.cert_path.clone(),
            });
        }
        let now = OffsetDateTime::now_utc();
        let paths = BundlePaths::new(&dir);
        let reason = match read_bundle(&paths)? {
            None => IssueReason::Missing,
            Some((cert_pem, key_pem)) => {
                match check_intermediate(ca, opts, &cert_pem, &key_pem, now)
                    .and_then(|()| self.not_rotating(name, &cert_pem))
                {
                    Ok(()) => {
                        if read_optional(&paths.ca)?.as_deref() != Some(ca.cert_pem()) {
                            write(&paths.ca, ca.cert_pem(), MODE_PUBLIC)?;
                        }
                        return Leaf::new(name, cert_pem, key_pem, paths, LeafStatus::Reused);
                    }
                    Err(reason) => reason,
                }
            }
        };
        tracing::info!(bundle = name, %reason, "issuing intermediate CA");
        let alg = ca.algorithm_for(opts.algorithm);
        let generated = cert::new_intermediate(&ca.issuer, ca.not_after, opts, alg, now)?;
        make_private_dir(&self.root)?;
        make_private_dir(&dir)?;
        write(&paths.key, &generated.key_pem, MODE_SECRET)?;
        write(&paths.cert, &generated.cert_pem, MODE_PUBLIC)?;
        write(&paths.ca, ca.cert_pem(), MODE_PUBLIC)?;
        let status = LeafStatus::Issued(reason);
        Leaf::new(name, generated.cert_pem, generated.key_pem, paths, status)
    }
}

/// The workspace certificate authority.
pub struct Ca {
    cert_pem: String,
    key_pem: String,
    cert_der: CertificateDer<'static>,
    cert_path: PathBuf,
    key_path: PathBuf,
    not_after: OffsetDateTime,
    /// `pathLenConstraint`; `None` when unconstrained.
    path_len: Option<u32>,
    /// Algorithm of the CA key, when it is one kiti generates.
    algorithm: Option<KeyAlgorithm>,
    issuer: Issuer<'static, KeyPair>,
}

/// Check that `cert_pem` (the CA file at `path`) can be trusted as a CA:
/// allowed to sign certificates and not expired.
fn check_ca_cert(
    cert_pem: &str,
    path: &Path,
    now: OffsetDateTime,
) -> Result<CertificateDer<'static>> {
    let corrupt = |reason| PkiError::CaCorrupt {
        path: path.to_owned(),
        reason,
    };
    let cert_der = cert::pem_to_der(cert_pem).map_err(corrupt)?;
    let x509 = cert::parse_der(&cert_der).map_err(corrupt)?;
    let can_sign = matches!(x509.key_usage(), Ok(Some(ku)) if ku.value.key_cert_sign());
    if !x509.is_ca() || !can_sign {
        return Err(PkiError::NotCa {
            path: path.to_owned(),
        });
    }
    // An imported CA may be an intermediate of the organisation's root.
    if x509.issuer().as_raw() == x509.subject().as_raw() {
        x509.verify_signature(None)
            .map_err(|e| corrupt(format!("self-signature does not verify: {e}")))?;
    }
    let not_after = cert::to_datetime(x509.validity().not_after);
    if not_after <= now {
        return Err(PkiError::CaExpired {
            path: path.to_owned(),
            not_after,
        });
    }
    drop(x509);
    Ok(cert_der)
}

impl Ca {
    fn from_parts(
        cert_pem: String,
        key_pem: String,
        cert_path: PathBuf,
        key_path: PathBuf,
        now: OffsetDateTime,
    ) -> Result<Self> {
        let corrupt = |path: &Path| {
            let path = path.to_owned();
            move |reason| PkiError::CaCorrupt { path, reason }
        };
        let cert_der = check_ca_cert(&cert_pem, &cert_path, now)?;
        let x509 = cert::parse_der(&cert_der).map_err(corrupt(&cert_path))?;
        let key = KeyPair::from_pem(&key_pem)
            .map_err(|e| e.to_string())
            .map_err(corrupt(&key_path))?;
        if !cert::key_matches(&key, &x509) {
            return Err(PkiError::CaKeyMismatch {
                cert: cert_path,
                key: key_path,
            });
        }
        let not_after = cert::to_datetime(x509.validity().not_after);
        let path_len = cert::path_len(&x509);
        let lifetime = not_after - cert::to_datetime(x509.validity().not_before);
        if not_after - now < lifetime / 10 {
            tracing::warn!(%not_after, "workspace CA expires soon; plan a rotation");
        }
        let algorithm = KeyAlgorithm::of_key(&key);
        let issuer = Issuer::from_ca_cert_der(&cert_der, key)
            .map_err(|e| e.to_string())
            .map_err(corrupt(&cert_path))?;
        drop(x509);
        Ok(Self {
            cert_pem,
            key_pem,
            cert_der,
            cert_path,
            key_path,
            not_after,
            path_len,
            algorithm,
            issuer,
        })
    }

    /// Algorithm of the CA key; `None` for kinds kiti does not generate
    /// (an imported RSA CA).
    pub fn key_algorithm(&self) -> Option<KeyAlgorithm> {
        self.algorithm
    }

    /// The algorithm of certificates it issues: `requested`, else its own,
    /// else the default.
    pub(crate) fn algorithm_for(&self, requested: Option<KeyAlgorithm>) -> KeyAlgorithm {
        requested.or(self.algorithm).unwrap_or_default()
    }

    /// Whether a certificate with a key of algorithm `have` still fits
    /// `requested`. Without a request, under a CA of a kind kiti does not
    /// generate, any key kiti generates is kept: a new default never
    /// reissues existing certificates.
    pub(crate) fn keeps(
        &self,
        requested: Option<KeyAlgorithm>,
        have: Option<KeyAlgorithm>,
    ) -> bool {
        match requested.or(self.algorithm) {
            Some(want) => have == Some(want),
            None => have.is_some(),
        }
    }

    pub fn cert_pem(&self) -> &str {
        &self.cert_pem
    }

    /// The CA private key (PEM, PKCS#8). Handle as a secret.
    pub fn key_pem(&self) -> &str {
        &self.key_pem
    }

    pub fn cert_der(&self) -> &CertificateDer<'static> {
        &self.cert_der
    }

    pub fn cert_path(&self) -> &Path {
        &self.cert_path
    }

    pub fn key_path(&self) -> &Path {
        &self.key_path
    }

    pub fn not_after(&self) -> OffsetDateTime {
        self.not_after
    }

    /// Public-key pin of the CA, see [`cert::spki_sha256`].
    pub fn spki_sha256(&self) -> Result<String> {
        cert::spki_sha256(&self.cert_pem)
    }

    pub fn info(&self) -> Result<CertInfo> {
        CertInfo::from_pem(&self.cert_pem)
    }
}

impl fmt::Debug for Ca {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ca")
            .field("cert_path", &self.cert_path)
            .field("key_path", &self.key_path)
            .field("not_after", &self.not_after)
            .finish_non_exhaustive()
    }
}

/// A leaf certificate bundle on disk.
pub struct Leaf {
    name: String,
    cert_pem: String,
    key_pem: String,
    cert_der: CertificateDer<'static>,
    paths: BundlePaths,
    not_after: OffsetDateTime,
    status: LeafStatus,
}

impl Leaf {
    fn new(
        name: &str,
        cert_pem: String,
        key_pem: String,
        paths: BundlePaths,
        status: LeafStatus,
    ) -> Result<Self> {
        let parse = |reason| PkiError::Parse {
            what: "leaf certificate",
            reason,
        };
        let cert_der = cert::pem_to_der(&cert_pem).map_err(parse)?;
        let x509 = cert::parse_der(&cert_der).map_err(parse)?;
        let not_after = cert::to_datetime(x509.validity().not_after);
        drop(x509);
        Ok(Self {
            name: name.to_owned(),
            cert_pem,
            key_pem,
            cert_der,
            paths,
            not_after,
            status,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn cert_pem(&self) -> &str {
        &self.cert_pem
    }

    /// The private key (PEM, PKCS#8). Handle as a secret.
    pub fn key_pem(&self) -> &str {
        &self.key_pem
    }

    pub fn cert_der(&self) -> &CertificateDer<'static> {
        &self.cert_der
    }

    pub fn cert_path(&self) -> &Path {
        &self.paths.cert
    }

    pub fn key_path(&self) -> &Path {
        &self.paths.key
    }

    /// Copy of the issuing CA certificate inside the bundle.
    pub fn ca_path(&self) -> &Path {
        &self.paths.ca
    }

    pub fn not_after(&self) -> OffsetDateTime {
        self.not_after
    }

    /// Whether the bundle was reused or (re)issued by [`Pki::ensure_leaf`].
    pub fn status(&self) -> &LeafStatus {
        &self.status
    }

    pub fn info(&self) -> Result<CertInfo> {
        CertInfo::from_pem(&self.cert_pem)
    }
}

impl fmt::Debug for Leaf {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Leaf")
            .field("name", &self.name)
            .field("cert_path", &self.paths.cert)
            .field("not_after", &self.not_after)
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

/// Outcome of [`Pki::ensure_leaf`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeafStatus {
    /// The existing bundle still fits the request.
    Reused,
    /// A new key and certificate were written.
    Issued(IssueReason),
}

/// Why a leaf was (re)issued.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum IssueReason {
    /// No bundle existed.
    Missing,
    /// The certificate or key could not be parsed.
    Unreadable(String),
    /// The key does not belong to the certificate.
    KeyMismatch,
    /// The key algorithm differs from the requested one.
    AlgorithmChanged,
    /// The certificate was not signed by the current CA (e.g. after rotation).
    NotSignedByCa,
    /// A rotation is in progress and this certificate predates it.
    Rotated,
    /// Common name or organization differ.
    SubjectChanged,
    /// A requested SAN is missing.
    SansChanged,
    /// Extended key usage differs, or the certificate is a CA.
    UsageChanged,
    /// The certificate is not valid yet.
    NotYetValid,
    /// Expired or within the renewal threshold.
    Expiring { not_after: OffsetDateTime },
    /// Replaced by a certificate the organisation provided.
    Imported,
}

impl fmt::Display for IssueReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("no certificate yet"),
            Self::Unreadable(why) => write!(f, "existing files unreadable: {why}"),
            Self::KeyMismatch => f.write_str("key does not match certificate"),
            Self::AlgorithmChanged => f.write_str("key algorithm changed"),
            Self::NotSignedByCa => f.write_str("not signed by the current CA"),
            Self::Rotated => f.write_str("issued before the rotation in progress"),
            Self::SubjectChanged => f.write_str("subject changed"),
            Self::SansChanged => f.write_str("subject alternative names changed"),
            Self::UsageChanged => f.write_str("key usage changed"),
            Self::NotYetValid => f.write_str("certificate not valid yet"),
            Self::Expiring { not_after } => write!(f, "expires at {not_after}"),
            Self::Imported => f.write_str("certificate provided by the kit"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BundlePaths {
    cert: PathBuf,
    key: PathBuf,
    ca: PathBuf,
}

impl BundlePaths {
    fn new(dir: &Path) -> Self {
        Self {
            cert: dir.join(TLS_CERT),
            key: dir.join(TLS_KEY),
            ca: dir.join(CA_CERT),
        }
    }
}

fn check_leaf(
    ca: &Ca,
    opts: &LeafOptions,
    wanted: &Sans,
    cert_pem: &str,
    key_pem: &str,
    now: OffsetDateTime,
) -> Result<(), IssueReason> {
    let der = cert::pem_to_der(cert_pem).map_err(IssueReason::Unreadable)?;
    let x509 = cert::parse_der(&der).map_err(IssueReason::Unreadable)?;
    let key = KeyPair::from_pem(key_pem).map_err(|e| IssueReason::Unreadable(e.to_string()))?;
    if !cert::key_matches(&key, &x509) {
        return Err(IssueReason::KeyMismatch);
    }
    if !ca.keeps(opts.algorithm, KeyAlgorithm::of_key(&key)) {
        return Err(IssueReason::AlgorithmChanged);
    }

    let ca_x509 = cert::parse_der(&ca.cert_der).map_err(IssueReason::Unreadable)?;
    let same_issuer = x509.issuer().as_raw() == ca_x509.subject().as_raw();
    if !same_issuer || x509.verify_signature(Some(ca_x509.public_key())).is_err() {
        return Err(IssueReason::NotSignedByCa);
    }

    let wanted_org: BTreeSet<String> = opts
        .organization
        .iter()
        .map(|o| o.trim().to_owned())
        .collect();
    if cert::common_name(&x509) != Some(opts.common_name.trim())
        || cert::organizations(&x509) != wanted_org
    {
        return Err(IssueReason::SubjectChanged);
    }
    if !cert::sans_of(&x509).contains_all(wanted) {
        return Err(IssueReason::SansChanged);
    }
    let usage = match x509.extended_key_usage() {
        Ok(Some(eku)) => match (eku.value.server_auth, eku.value.client_auth) {
            (true, true) => Some(Usage::Both),
            (true, false) => Some(Usage::ServerAuth),
            (false, true) => Some(Usage::ClientAuth),
            (false, false) => None,
        },
        _ => None,
    };
    if x509.is_ca() || usage != Some(opts.usage) {
        return Err(IssueReason::UsageChanged);
    }

    let not_before = cert::to_datetime(x509.validity().not_before);
    let not_after = cert::to_datetime(x509.validity().not_after);
    if now < not_before {
        return Err(IssueReason::NotYetValid);
    }
    let threshold = renew_threshold(opts.renew_before, not_after - not_before);
    if not_after - now <= threshold {
        return Err(IssueReason::Expiring { not_after });
    }
    Ok(())
}

fn check_intermediate(
    ca: &Ca,
    opts: &CaOptions,
    cert_pem: &str,
    key_pem: &str,
    now: OffsetDateTime,
) -> Result<(), IssueReason> {
    let der = cert::pem_to_der(cert_pem).map_err(IssueReason::Unreadable)?;
    let x509 = cert::parse_der(&der).map_err(IssueReason::Unreadable)?;
    let key = KeyPair::from_pem(key_pem).map_err(|e| IssueReason::Unreadable(e.to_string()))?;
    if !cert::key_matches(&key, &x509) {
        return Err(IssueReason::KeyMismatch);
    }
    if !ca.keeps(opts.algorithm, KeyAlgorithm::of_key(&key)) {
        return Err(IssueReason::AlgorithmChanged);
    }
    let ca_x509 = cert::parse_der(&ca.cert_der).map_err(IssueReason::Unreadable)?;
    let same_issuer = x509.issuer().as_raw() == ca_x509.subject().as_raw();
    if !same_issuer || x509.verify_signature(Some(ca_x509.public_key())).is_err() {
        return Err(IssueReason::NotSignedByCa);
    }
    let wanted_org: BTreeSet<String> = opts
        .organization
        .iter()
        .map(|o| o.trim().to_owned())
        .collect();
    if cert::common_name(&x509) != Some(opts.common_name.trim())
        || cert::organizations(&x509) != wanted_org
    {
        return Err(IssueReason::SubjectChanged);
    }
    if !x509.is_ca() {
        return Err(IssueReason::UsageChanged);
    }
    let not_before = cert::to_datetime(x509.validity().not_before);
    let not_after = cert::to_datetime(x509.validity().not_after);
    if now < not_before {
        return Err(IssueReason::NotYetValid);
    }
    if not_after - now <= renew_threshold(None, not_after - not_before) {
        return Err(IssueReason::Expiring { not_after });
    }
    Ok(())
}

/// The explicit threshold, or min(30 days, lifetime / 3).
fn renew_threshold(explicit: Option<Duration>, lifetime: time::Duration) -> time::Duration {
    let cap = |d: Duration| time::Duration::try_from(d).unwrap_or(time::Duration::MAX);
    match explicit {
        Some(d) => cap(d),
        None => (lifetime / 3_i32).min(cap(DEFAULT_RENEW_BEFORE)),
    }
}

fn check_bundle_name(name: &str) -> Result<()> {
    let invalid = |reason| {
        Err(PkiError::InvalidName {
            name: name.to_owned(),
            reason,
        })
    };
    if name.is_empty() || name.len() > 64 {
        return invalid("must be 1 to 64 characters long");
    }
    if name == CA_DIR {
        return invalid("is reserved for the CA");
    }
    if name == PREVIOUS_DIR {
        return invalid("is reserved for the previous generation during a rotation");
    }
    let mut bytes = name.bytes();
    let first_ok = bytes
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let rest_ok = bytes
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'));
    if !first_ok || !rest_ok {
        return invalid("contains characters outside [a-z0-9._-]");
    }
    Ok(())
}

fn read_bundle(paths: &BundlePaths) -> Result<Option<(String, String)>> {
    match (read_optional(&paths.cert)?, read_optional(&paths.key)?) {
        (Some(c), Some(k)) => Ok(Some((c, k))),
        _ => Ok(None),
    }
}

/// Read a file as UTF-8; `None` if it does not exist. Non-UTF-8 content reads
/// as an empty string so that it surfaces as a parse error, not an I/O error.
fn read_optional(path: &Path) -> Result<Option<String>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(String::from_utf8(bytes).unwrap_or_default())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_err(path)(e)),
    }
}

fn write(path: &Path, content: &str, mode: u32) -> Result<()> {
    write_atomic(path, content.as_bytes(), mode).map_err(io_err(path))
}

/// Make the renames done in directory `path` durable.
fn sync_dir(path: &Path) -> Result<()> {
    std::fs::File::open(path)
        .and_then(|d| d.sync_all())
        .map_err(io_err(path))
}

fn make_private_dir(path: &Path) -> Result<()> {
    ensure_dir(path, MODE_DIR_PRIVATE).map_err(io_err(path))
}

#[cfg(unix)]
fn warn_if_exposed(key: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(key)
        && meta.permissions().mode() & 0o077 != 0
    {
        tracing::warn!(path = %key.display(), "CA key is readable by group or others");
    }
}

#[cfg(not(unix))]
fn warn_if_exposed(_key: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_names() {
        for ok in ["etcd", "kube-apiserver", "a.b_c-1", "0"] {
            assert!(check_bundle_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "ca",
            "previous",
            "..",
            ".hidden",
            "a/b",
            "Upper",
            "-x",
            &"x".repeat(65),
        ] {
            assert!(check_bundle_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn threshold_is_min_of_30_days_and_a_third() {
        let year = time::Duration::days(365);
        assert_eq!(renew_threshold(None, year), time::Duration::days(30));
        assert_eq!(
            renew_threshold(None, time::Duration::days(3)),
            time::Duration::days(1)
        );
        let hour = Duration::from_hours(1);
        assert_eq!(renew_threshold(Some(hour), year), time::Duration::hours(1));
    }
}

// Bring-your-own CA, rotation and listing (needs this module's internals).
#[path = "import.rs"]
mod import;
pub use import::{Generation, PREVIOUS_DIR, StoredCert};

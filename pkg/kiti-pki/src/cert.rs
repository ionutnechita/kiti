// SPDX-License-Identifier: Apache-2.0
//! Certificate generation and inspection.

use std::collections::BTreeSet;
use std::net::IpAddr;
use std::time::Duration;

use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, SanType, SerialNumber,
};
use rustls_pki_types::CertificateDer;
use rustls_pki_types::pem::PemObject;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use x509_parser::certificate::X509Certificate;
use x509_parser::extensions::GeneralName;
use x509_parser::time::ASN1Time;

use crate::error::{PkiError, Result};
use crate::options::{CaOptions, KeyAlgorithm, LeafOptions, Sans};

/// How far `notBefore` is backdated to tolerate clock skew between machines.
pub const CLOCK_SKEW: Duration = Duration::from_mins(5);

/// A freshly generated certificate and its private key, both PEM.
pub(crate) struct Generated {
    pub(crate) cert_pem: String,
    pub(crate) key_pem: String,
}

/// Generate a self-signed CA.
pub(crate) fn new_ca(opts: &CaOptions, now: OffsetDateTime) -> Result<Generated> {
    let key = generate_key(opts.algorithm)?;
    let mut params = CertificateParams::default();
    params.distinguished_name = subject(&opts.common_name, opts.organization.as_deref());
    params.serial_number = Some(random_serial()?);
    (params.not_before, params.not_after) = window(now, opts.validity, None)?;
    // One level of intermediates: per-cluster issuers (cert-manager) sign
    // with an intermediate so that this key never leaves the Day-0 host.
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(1));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let cert = params.self_signed(&key)?;
    Ok(Generated {
        cert_pem: cert.pem(),
        key_pem: key.serialize_pem(),
    })
}

/// Generate an intermediate CA (no further intermediates below it) signed
/// by `issuer`, expiring no later than `ca_not_after`.
pub(crate) fn new_intermediate(
    issuer: &Issuer<'_, KeyPair>,
    ca_not_after: OffsetDateTime,
    opts: &CaOptions,
    now: OffsetDateTime,
) -> Result<Generated> {
    let key = generate_key(opts.algorithm)?;
    let mut params = CertificateParams::default();
    params.distinguished_name = subject(&opts.common_name, opts.organization.as_deref());
    params.serial_number = Some(random_serial()?);
    (params.not_before, params.not_after) = window(now, opts.validity, Some(ca_not_after))?;
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    params.use_authority_key_identifier_extension = true;
    let cert = params.signed_by(&key, issuer)?;
    Ok(Generated {
        cert_pem: cert.pem(),
        key_pem: key.serialize_pem(),
    })
}

/// Generate a leaf signed by `issuer`, expiring no later than `ca_not_after`.
pub(crate) fn new_leaf(
    issuer: &Issuer<'_, KeyPair>,
    ca_not_after: OffsetDateTime,
    opts: &LeafOptions,
    sans: &Sans,
    now: OffsetDateTime,
) -> Result<Generated> {
    let key = generate_key(opts.algorithm)?;
    let mut params = CertificateParams::default();
    params.distinguished_name = subject(&opts.common_name, opts.organization.as_deref());
    params.serial_number = Some(random_serial()?);
    (params.not_before, params.not_after) = window(now, opts.validity, Some(ca_not_after))?;
    params.is_ca = IsCa::ExplicitNoCa;
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    if opts.usage.server() {
        params
            .extended_key_usages
            .push(ExtendedKeyUsagePurpose::ServerAuth);
    }
    if opts.usage.client() {
        params
            .extended_key_usages
            .push(ExtendedKeyUsagePurpose::ClientAuth);
    }
    params.use_authority_key_identifier_extension = true;
    for name in &sans.dns {
        params
            .subject_alt_names
            .push(SanType::DnsName(name.clone().try_into()?));
    }
    params
        .subject_alt_names
        .extend(sans.ips.iter().copied().map(SanType::IpAddress));
    let cert = params.signed_by(&key, issuer)?;
    Ok(Generated {
        cert_pem: cert.pem(),
        key_pem: key.serialize_pem(),
    })
}

fn generate_key(alg: KeyAlgorithm) -> Result<KeyPair> {
    Ok(KeyPair::generate_for(alg.signature_algorithm())?)
}

fn subject(common_name: &str, organization: Option<&str>) -> DistinguishedName {
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, common_name.trim());
    if let Some(o) = organization {
        dn.push(DnType::OrganizationName, o.trim());
    }
    dn
}

/// 128 random bits with the top bit cleared, so the DER integer is positive.
fn random_serial() -> Result<SerialNumber> {
    let mut bytes = [0u8; 16];
    crate::tls::ring_provider()
        .secure_random
        .fill(&mut bytes)
        .map_err(|_| PkiError::Random)?;
    bytes[0] &= 0x7f;
    Ok(SerialNumber::from_slice(&bytes))
}

/// `(notBefore, notAfter)`: backdated by [`CLOCK_SKEW`], capped at `cap`.
fn window(
    now: OffsetDateTime,
    validity: Duration,
    cap: Option<OffsetDateTime>,
) -> Result<(OffsetDateTime, OffsetDateTime)> {
    let too_long = || PkiError::InvalidOptions("validity is too long".into());
    let validity = time::Duration::try_from(validity).map_err(|_| too_long())?;
    let skew = time::Duration::try_from(CLOCK_SKEW).map_err(|_| too_long())?;
    let mut not_after = now.checked_add(validity).ok_or_else(too_long)?;
    if let Some(cap) = cap.filter(|cap| *cap < not_after) {
        tracing::warn!(%cap, "leaf validity capped at CA expiry");
        not_after = cap;
    }
    Ok((now - skew, not_after))
}

/// Decode the first `CERTIFICATE` block of `pem`.
pub(crate) fn pem_to_der(pem: &str) -> Result<CertificateDer<'static>, String> {
    CertificateDer::from_pem_slice(pem.as_bytes()).map_err(|e| e.to_string())
}

pub(crate) fn parse_der<'a>(der: &'a CertificateDer<'_>) -> Result<X509Certificate<'a>, String> {
    match x509_parser::parse_x509_certificate(der) {
        Ok(([], cert)) => Ok(cert),
        Ok(_) => Err("trailing data after certificate".into()),
        Err(e) => Err(e.to_string()),
    }
}

pub(crate) fn to_datetime(t: ASN1Time) -> OffsetDateTime {
    // The ASN.1 time was itself built from an `OffsetDateTime`, so this is lossless.
    OffsetDateTime::from_unix_timestamp(t.timestamp()).unwrap_or(OffsetDateTime::UNIX_EPOCH)
}

/// Whether `key` is the private half of the certificate's public key.
pub(crate) fn key_matches(key: &KeyPair, cert: &X509Certificate<'_>) -> bool {
    use rcgen::PublicKeyData;
    key.der_bytes() == cert.public_key().subject_public_key.data.as_ref()
}

/// DNS and IP SANs of a certificate.
pub(crate) fn sans_of(cert: &X509Certificate<'_>) -> Sans {
    let mut sans = Sans::default();
    if let Ok(Some(ext)) = cert.subject_alternative_name() {
        for name in &ext.value.general_names {
            match name {
                GeneralName::DNSName(n) => {
                    sans.dns.insert(n.to_ascii_lowercase());
                }
                GeneralName::IPAddress(b) => {
                    if let Some(ip) = ip_from_bytes(b) {
                        sans.ips.insert(ip);
                    }
                }
                _ => {}
            }
        }
    }
    sans
}

fn ip_from_bytes(b: &[u8]) -> Option<IpAddr> {
    if let Ok(v4) = <[u8; 4]>::try_from(b) {
        Some(IpAddr::from(v4))
    } else {
        <[u8; 16]>::try_from(b).ok().map(IpAddr::from)
    }
}

/// First common name of the subject.
pub(crate) fn common_name<'a>(cert: &'a X509Certificate<'_>) -> Option<&'a str> {
    cert.subject()
        .iter_common_name()
        .next()
        .and_then(|a| a.as_str().ok())
}

/// Organizations (`O`) of the subject.
pub(crate) fn organizations(cert: &X509Certificate<'_>) -> BTreeSet<String> {
    cert.subject()
        .iter_organization()
        .filter_map(|a| a.as_str().ok().map(str::to_owned))
        .collect()
}

fn spki_pin(cert: &X509Certificate<'_>) -> String {
    format!(
        "sha256:{}",
        hex::encode(Sha256::digest(cert.public_key().raw))
    )
}

/// SHA-256 pin of a certificate's `SubjectPublicKeyInfo`, as `sha256:<hex>`.
///
/// This is the format used for CA public-key pinning during node discovery;
/// it stays the same when a certificate is reissued for the same key.
pub fn spki_sha256(cert_pem: &str) -> Result<String> {
    let parse = |reason| PkiError::Parse {
        what: "certificate",
        reason,
    };
    let der = pem_to_der(cert_pem).map_err(parse)?;
    let cert = parse_der(&der).map_err(parse)?;
    Ok(spki_pin(&cert))
}

/// Human-oriented summary of a certificate.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct CertInfo {
    /// Subject distinguished name, e.g. `CN=kiti root CA`.
    pub subject: String,
    /// Issuer distinguished name.
    pub issuer: String,
    /// DNS names, then IP addresses.
    pub sans: Vec<String>,
    pub not_before: OffsetDateTime,
    pub not_after: OffsetDateTime,
    /// Serial number, lowercase hex.
    pub serial: String,
    /// Whether `basicConstraints` says `CA:true`.
    pub is_ca: bool,
    /// Public-key pin, see [`spki_sha256`].
    pub spki_sha256: String,
}

impl CertInfo {
    /// Inspect the first certificate in `pem`.
    pub fn from_pem(pem: &str) -> Result<Self> {
        let parse = |reason| PkiError::Parse {
            what: "certificate",
            reason,
        };
        let der = pem_to_der(pem).map_err(parse)?;
        let cert = parse_der(&der).map_err(parse)?;
        let sans = sans_of(&cert);
        Ok(Self {
            subject: cert.subject().to_string(),
            issuer: cert.issuer().to_string(),
            sans: sans
                .dns
                .into_iter()
                .chain(sans.ips.iter().map(IpAddr::to_string))
                .collect(),
            not_before: to_datetime(cert.validity().not_before),
            not_after: to_datetime(cert.validity().not_after),
            serial: hex::encode(cert.raw_serial()),
            is_ca: cert.is_ca(),
            spki_sha256: spki_pin(&cert),
        })
    }

    /// Whether the certificate is within its validity period at `at`.
    pub fn is_valid_at(&self, at: OffsetDateTime) -> bool {
        self.not_before <= at && at < self.not_after
    }
}

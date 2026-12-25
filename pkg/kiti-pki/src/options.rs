// SPDX-License-Identifier: Apache-2.0
//! Options for CA and leaf certificates.

use std::collections::BTreeSet;
use std::fmt;
use std::net::IpAddr;
use std::time::Duration;

use rcgen::{KeyPair, SignatureAlgorithm};

use crate::error::{PkiError, Result};

const DAY: u64 = 24 * 60 * 60;

/// Default CA lifetime: 10 years.
pub const DEFAULT_CA_VALIDITY: Duration = Duration::from_secs(3650 * DAY);
/// Default leaf lifetime: 1 year.
pub const DEFAULT_LEAF_VALIDITY: Duration = Duration::from_secs(365 * DAY);
/// Upper bound of the default renewal threshold (see [`LeafOptions::renew_before`]).
pub const DEFAULT_RENEW_BEFORE: Duration = Duration::from_secs(30 * DAY);
/// Default CA common name.
pub const DEFAULT_CA_COMMON_NAME: &str = "kiti root CA";

/// Key algorithm for generated keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KeyAlgorithm {
    /// ECDSA on NIST P-256 with SHA-256. Universally supported.
    EcdsaP256,
    /// ECDSA on NIST P-384 with SHA-384. Accepted by every client kiti
    /// talks to (Go, rustls, OpenSSL, browsers); the default.
    #[default]
    EcdsaP384,
    /// Ed25519. Not accepted by every TLS client.
    Ed25519,
}

impl KeyAlgorithm {
    pub(crate) fn signature_algorithm(self) -> &'static SignatureAlgorithm {
        match self {
            Self::EcdsaP256 => &rcgen::PKCS_ECDSA_P256_SHA256,
            Self::EcdsaP384 => &rcgen::PKCS_ECDSA_P384_SHA384,
            Self::Ed25519 => &rcgen::PKCS_ED25519,
        }
    }

    /// The algorithm of an existing key, if it is one kiti generates.
    pub(crate) fn of_key(key: &KeyPair) -> Option<Self> {
        [Self::EcdsaP256, Self::EcdsaP384, Self::Ed25519]
            .into_iter()
            .find(|a| key.algorithm() == a.signature_algorithm())
    }
}

impl fmt::Display for KeyAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::EcdsaP256 => "ecdsa-p256",
            Self::EcdsaP384 => "ecdsa-p384",
            Self::Ed25519 => "ed25519",
        })
    }
}

/// What a leaf certificate may be used for (extended key usage).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Usage {
    /// TLS server (`serverAuth`).
    #[default]
    ServerAuth,
    /// TLS client (`clientAuth`).
    ClientAuth,
    /// Both server and client.
    Both,
}

impl Usage {
    pub(crate) fn server(self) -> bool {
        matches!(self, Self::ServerAuth | Self::Both)
    }

    pub(crate) fn client(self) -> bool {
        matches!(self, Self::ClientAuth | Self::Both)
    }
}

/// Options for the workspace CA.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaOptions {
    /// Subject common name. Default: [`DEFAULT_CA_COMMON_NAME`].
    pub common_name: String,
    /// Subject organization (`O`), if any.
    pub organization: Option<String>,
    /// Lifetime from issuance. Default: [`DEFAULT_CA_VALIDITY`].
    pub validity: Duration,
    /// Key algorithm. `None`: [`KeyAlgorithm::default`] for a new CA, the
    /// CA's own for an intermediate.
    pub algorithm: Option<KeyAlgorithm>,
}

impl Default for CaOptions {
    fn default() -> Self {
        Self {
            common_name: DEFAULT_CA_COMMON_NAME.to_owned(),
            organization: None,
            validity: DEFAULT_CA_VALIDITY,
            algorithm: None,
        }
    }
}

impl CaOptions {
    pub(crate) fn validate(&self) -> Result<()> {
        check_subject(&self.common_name, self.organization.as_deref())?;
        check_validity(self.validity)
    }
}

/// Options for a leaf certificate.
///
/// DNS names are compared case-insensitively and without a trailing dot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeafOptions {
    /// Subject common name (for client certificates, often the user name).
    pub common_name: String,
    /// Subject organization (`O`), e.g. a group for client certificates.
    pub organization: Option<String>,
    /// DNS subject alternative names. `*.` wildcards are allowed as the first label.
    pub dns_names: Vec<String>,
    /// IP subject alternative names.
    pub ip_addresses: Vec<IpAddr>,
    /// Extended key usage. Server certificates need at least one SAN.
    pub usage: Usage,
    /// Lifetime from issuance, capped at the CA's expiry. Default: [`DEFAULT_LEAF_VALIDITY`].
    pub validity: Duration,
    /// Key algorithm. `None`: the CA's (or [`KeyAlgorithm::default`] when
    /// the CA key is of another kind, such as an imported RSA CA), so a
    /// workspace keeps the algorithm its CA was made with.
    pub algorithm: Option<KeyAlgorithm>,
    /// Reissue when less than this remains. `None` means the smaller of
    /// [`DEFAULT_RENEW_BEFORE`] and a third of the certificate's lifetime.
    pub renew_before: Option<Duration>,
}

impl Default for LeafOptions {
    fn default() -> Self {
        Self {
            common_name: String::new(),
            organization: None,
            dns_names: Vec::new(),
            ip_addresses: Vec::new(),
            usage: Usage::default(),
            validity: DEFAULT_LEAF_VALIDITY,
            algorithm: None,
            renew_before: None,
        }
    }
}

impl LeafOptions {
    /// Options with the given common name and usage; everything else default.
    pub fn new(common_name: impl Into<String>, usage: Usage) -> Self {
        Self {
            common_name: common_name.into(),
            usage,
            ..Self::default()
        }
    }

    /// Add a DNS SAN.
    #[must_use]
    pub fn dns(mut self, name: impl Into<String>) -> Self {
        self.dns_names.push(name.into());
        self
    }

    /// Add an IP SAN.
    #[must_use]
    pub fn ip(mut self, addr: IpAddr) -> Self {
        self.ip_addresses.push(addr);
        self
    }

    /// Check the options and return the normalized SAN sets.
    pub(crate) fn validate(&self) -> Result<Sans> {
        check_subject(&self.common_name, self.organization.as_deref())?;
        check_validity(self.validity)?;
        let dns = self
            .dns_names
            .iter()
            .map(|n| normalize_dns(n))
            .collect::<Result<_>>()?;
        let sans = Sans {
            dns,
            ips: self.ip_addresses.iter().copied().collect(),
        };
        if self.usage.server() && sans.is_empty() {
            return Err(PkiError::InvalidOptions(format!(
                "server certificate {:?} needs at least one DNS name or IP address",
                self.common_name
            )));
        }
        Ok(sans)
    }
}

/// Normalized subject alternative names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Sans {
    pub(crate) dns: BTreeSet<String>,
    pub(crate) ips: BTreeSet<IpAddr>,
}

impl Sans {
    pub(crate) fn is_empty(&self) -> bool {
        self.dns.is_empty() && self.ips.is_empty()
    }

    pub(crate) fn contains_all(&self, wanted: &Sans) -> bool {
        self.dns.is_superset(&wanted.dns) && self.ips.is_superset(&wanted.ips)
    }
}

fn check_subject(common_name: &str, organization: Option<&str>) -> Result<()> {
    if common_name.trim().is_empty() {
        return Err(PkiError::InvalidOptions(
            "common name must not be empty".into(),
        ));
    }
    if organization.is_some_and(|o| o.trim().is_empty()) {
        return Err(PkiError::InvalidOptions(
            "organization must not be empty if set".into(),
        ));
    }
    Ok(())
}

fn check_validity(validity: Duration) -> Result<()> {
    if validity < Duration::from_mins(1) {
        return Err(PkiError::InvalidOptions(
            "validity must be at least one minute".into(),
        ));
    }
    Ok(())
}

/// Lowercase, strip one trailing dot and check RFC 1123 label syntax.
pub(crate) fn normalize_dns(name: &str) -> Result<String> {
    let invalid = |why: &str| PkiError::InvalidOptions(format!("DNS name {name:?} {why}"));
    let lower = name.trim().to_ascii_lowercase();
    let n = lower.strip_suffix('.').unwrap_or(&lower);
    if n.is_empty() || n.len() > 253 {
        return Err(invalid("must be 1 to 253 characters long"));
    }
    for (i, label) in n.split('.').enumerate() {
        if i == 0 && label == "*" {
            continue;
        }
        let ok_chars = label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if label.is_empty() || label.len() > 63 || !ok_chars {
            return Err(invalid("has an invalid label"));
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err(invalid("has a label starting or ending with `-`"));
        }
    }
    Ok(n.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dns_normalization() {
        assert_eq!(
            normalize_dns("API.Example.com.").unwrap(),
            "api.example.com"
        );
        assert_eq!(normalize_dns("*.svc.local").unwrap(), "*.svc.local");
        for bad in ["", ".", "a..b", "-a.b", "a_b", "a.*", "ä.com", "a b"] {
            assert!(normalize_dns(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn server_cert_needs_san() {
        let o = LeafOptions::new("srv", Usage::ServerAuth);
        assert!(matches!(o.validate(), Err(PkiError::InvalidOptions(_))));
        let o = LeafOptions::new("admin", Usage::ClientAuth);
        assert!(o.validate().unwrap().is_empty());
    }

    #[test]
    fn rejects_tiny_validity_and_empty_cn() {
        let o = LeafOptions {
            validity: Duration::from_secs(1),
            ..LeafOptions::new("x", Usage::ClientAuth)
        };
        assert!(o.validate().is_err());
        assert!(
            CaOptions {
                common_name: " ".into(),
                ..CaOptions::default()
            }
            .validate()
            .is_err()
        );
    }
}

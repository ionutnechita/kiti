// SPDX-License-Identifier: Apache-2.0
//! Workspace PKI for kiti.
//!
//! One self-signed CA per workspace signs named leaf bundles for cluster
//! components and clients:
//!
//! ```text
//! <workspace>/.kiti/pki/
//!   ca/ca.crt, ca/ca.key            the CA (key mode 0600)
//!   <name>/tls.crt, tls.key, ca.crt one bundle per leaf
//!   previous/ca/ca.crt, previous/<name>/tls.crt
//!                                   the generation before a rotation
//! ```
//!
//! - [`Pki::ensure_ca`] creates the CA once and afterwards only loads it; a
//!   damaged, mismatched or expired CA is an error, never silently replaced.
//!   Replacing it is the explicit [`Pki::rotate_ca_to`], which keeps the
//!   previous generation trusted until [`Pki::finish_rotation`].
//! - [`Pki::ensure_leaf`] is idempotent: it reuses a bundle while it still fits
//!   the request and reissues it otherwise, reporting why in [`Leaf::status`].
//! - [`server_config`] / [`client_config`] turn bundles into rustls configs.
//!
//! ```no_run
//! use kiti_pki::{CaOptions, LeafOptions, Pki, Usage};
//!
//! # fn main() -> kiti_pki::Result<()> {
//! let pki = Pki::open("/srv/site/.kiti/pki");
//! let ca = pki.ensure_ca(&CaOptions::default())?;
//! let opts = LeafOptions::new("registry", Usage::ServerAuth).dns("registry.local");
//! let leaf = pki.ensure_leaf(&ca, "registry", &opts)?;
//! println!("{}: {:?}, pin {}", leaf.name(), leaf.status(), ca.spki_sha256()?);
//! # Ok(())
//! # }
//! ```

mod cert;
mod error;
mod options;
mod store;
mod tls;

pub use cert::{CLOCK_SKEW, CertInfo, chain_to_ca, is_signed_by, spki_sha256};
pub use error::{PkiError, Result};
pub use options::{
    CaOptions, DEFAULT_CA_COMMON_NAME, DEFAULT_CA_VALIDITY, DEFAULT_LEAF_VALIDITY,
    DEFAULT_RENEW_BEFORE, KeyAlgorithm, LeafOptions, Usage,
};
pub use store::{
    CA_CERT, CA_DIR, CA_KEY, Ca, Generation, IssueReason, Leaf, LeafStatus, PREVIOUS_DIR, Pki,
    StoredCert, TLS_CERT, TLS_KEY,
};
pub use tls::{client_config, server_config};

#[cfg(test)]
mod tests;

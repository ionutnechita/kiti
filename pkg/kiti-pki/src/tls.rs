// SPDX-License-Identifier: Apache-2.0
//! rustls configurations built from workspace certificates.
//!
//! The ring provider is passed explicitly; nothing depends on a
//! process-wide default provider being installed.

use std::sync::Arc;

use rustls::crypto::CryptoProvider;
use rustls::server::WebPkiClientVerifier;
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use rustls_pki_types::PrivateKeyDer;
use rustls_pki_types::pem::PemObject;

use crate::error::{PkiError, Result};
use crate::store::{Ca, Leaf};

const VERSIONS: &[&rustls::SupportedProtocolVersion] =
    &[&rustls::version::TLS13, &rustls::version::TLS12];

/// The *ring* crypto provider, always passed explicitly.
///
/// rustls deprecates this constructor because *ring* lacks post-quantum key
/// exchange; switching providers is a workspace-wide decision, so the one
/// exemption lives here.
#[expect(deprecated, reason = "ring is the workspace's rustls provider")]
pub(crate) fn ring_provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(ring_provider())
}

fn roots(ca: &Ca) -> Result<Arc<RootCertStore>> {
    let mut roots = RootCertStore::empty();
    roots.add(ca.cert_der().clone())?;
    Ok(Arc::new(roots))
}

fn private_key(leaf: &Leaf) -> Result<PrivateKeyDer<'static>> {
    PrivateKeyDer::from_pem_slice(leaf.key_pem().as_bytes()).map_err(|e| PkiError::Parse {
        what: "private key",
        reason: e.to_string(),
    })
}

/// TLS 1.2/1.3 server configuration presenting `leaf`.
///
/// With `require_client_auth`, clients must present a certificate issued by `ca`.
pub fn server_config(leaf: &Leaf, ca: &Ca, require_client_auth: bool) -> Result<ServerConfig> {
    let provider = provider();
    let builder =
        ServerConfig::builder_with_provider(provider.clone()).with_protocol_versions(VERSIONS)?;
    let builder = if require_client_auth {
        let verifier = WebPkiClientVerifier::builder_with_provider(roots(ca)?, provider).build()?;
        builder.with_client_cert_verifier(verifier)
    } else {
        builder.with_no_client_auth()
    };
    Ok(builder.with_single_cert(vec![leaf.cert_der().clone()], private_key(leaf)?)?)
}

/// TLS 1.2/1.3 client configuration trusting only `ca`, optionally
/// presenting `client` for mutual TLS.
pub fn client_config(ca: &Ca, client: Option<&Leaf>) -> Result<ClientConfig> {
    let builder = ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(VERSIONS)?
        .with_root_certificates(roots(ca)?);
    Ok(match client {
        Some(leaf) => {
            builder.with_client_auth_cert(vec![leaf.cert_der().clone()], private_key(leaf)?)?
        }
        None => builder.with_no_client_auth(),
    })
}

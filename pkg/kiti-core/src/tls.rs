// SPDX-License-Identifier: Apache-2.0
//! The process-wide TLS crypto provider.

/// Make ring the process's rustls crypto provider unless one is already
/// installed. Idempotent and cheap; every constructor of a TLS client calls
/// it, so library users need not. (rustls keeps this one setting
/// process-global by design.)
#[expect(
    deprecated,
    reason = "ring lacks post-quantum key exchange; aws-lc-rs would need cmake and a C toolchain"
)]
pub fn ensure_crypto_provider() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // Losing a race to another thread is fine: a provider is installed.
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
}

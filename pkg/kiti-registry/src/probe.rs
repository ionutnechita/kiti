// SPDX-License-Identifier: Apache-2.0
use std::time::{Duration, Instant};

use secrecy::ExposeSecret;

use crate::{Credentials, RegistryError};

#[derive(Clone, Debug)]
pub struct ProbeOptions {
    pub timeout: Duration,
    pub interval: Duration,
}

impl Default for ProbeOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(60),
            interval: Duration::from_millis(500),
        }
    }
}

/// Wait until the registry at `base_url` (`https://host:port`) answers
/// `/v2/` over TLS verified against `ca_pem`: anonymous requests must be
/// refused (401) and `creds` accepted (200). Proves TLS, auth and storage
/// are wired, not merely that a port is open.
pub async fn probe(
    base_url: &str,
    ca_pem: &[u8],
    creds: &Credentials,
    opts: &ProbeOptions,
) -> Result<(), RegistryError> {
    let ca = reqwest::Certificate::from_pem(ca_pem).map_err(RegistryError::Ca)?;
    kiti_core::tls::ensure_crypto_provider();
    let client = reqwest::Client::builder()
        .tls_certs_only([ca])
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(RegistryError::Ca)?;
    let url = format!("{}/v2/", base_url.trim_end_matches('/'));
    let start = Instant::now();
    let mut last = String::from("no attempt");
    while start.elapsed() < opts.timeout {
        match check(&client, &url, creds).await {
            Ok(()) => return Ok(()),
            Err(e) => {
                tracing::debug!(%url, error = %e, "registry not ready");
                last = e;
            }
        }
        tokio::time::sleep(opts.interval).await;
    }
    Err(RegistryError::NotReady {
        url,
        waited: opts.timeout,
        last,
    })
}

async fn check(client: &reqwest::Client, url: &str, creds: &Credentials) -> Result<(), String> {
    let anon = client.get(url).send().await.map_err(|e| format!("{e:#}"))?;
    if anon.status() != reqwest::StatusCode::UNAUTHORIZED {
        return Err(format!(
            "anonymous request returned {}, expected 401",
            anon.status()
        ));
    }
    let authed = client
        .get(url)
        .basic_auth(&creds.username, Some(creds.password.expose_secret()))
        .send()
        .await
        .map_err(|e| format!("{e:#}"))?;
    if !authed.status().is_success() {
        return Err(format!(
            "authenticated request returned {}",
            authed.status()
        ));
    }
    Ok(())
}

// SPDX-License-Identifier: Apache-2.0
//! The few Harbor API v2.0 calls kiti needs.

use std::time::Duration;

use secrecy::ExposeSecret;

use crate::{Credentials, RegistryError};

/// Whether `name` is a valid Harbor project name.
pub fn is_harbor_project_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name.split(['.', '_', '-']).all(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

/// Make sure every project in `names` exists in the Harbor at `base_url`
/// (`https://host:port`), creating missing ones as private projects.
/// Returns the projects created now. Idempotent.
pub async fn ensure_harbor_projects(
    base_url: &str,
    ca_pem: Option<&[u8]>,
    creds: &Credentials,
    names: impl IntoIterator<Item = &str>,
) -> Result<Vec<String>, RegistryError> {
    kiti_core::tls::ensure_crypto_provider();
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(30));
    if let Some(pem) = ca_pem {
        let certs = reqwest::Certificate::from_pem_bundle(pem).map_err(RegistryError::Ca)?;
        builder = builder.tls_certs_merge(certs);
    }
    let client = builder.build().map_err(RegistryError::Ca)?;
    let url = format!("{}/api/v2.0/projects", base_url.trim_end_matches('/'));
    let mut created = Vec::new();
    for name in names {
        if !is_harbor_project_name(name) {
            return Err(RegistryError::HarborApi {
                what: format!("create project `{name}`"),
                reason: "not a valid Harbor project name (a-z, 0-9, `._-`)".into(),
            });
        }
        let body = serde_json::json!({"project_name": name, "metadata": {"public": "false"}});
        let resp = client
            .post(&url)
            .basic_auth(&creds.username, Some(creds.password.expose_secret()))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .send()
            .await
            .map_err(|e| RegistryError::HarborApi {
                what: format!("create project `{name}`"),
                reason: e.without_url().to_string(),
            })?;
        match resp.status().as_u16() {
            201 => {
                tracing::info!(project = name, "created Harbor project");
                created.push(name.to_owned());
            }
            409 => tracing::debug!(project = name, "Harbor project exists"),
            s => {
                let text = resp.text().await.unwrap_or_default();
                return Err(RegistryError::HarborApi {
                    what: format!("create project `{name}`"),
                    reason: format!("HTTP {s}: {}", text.chars().take(300).collect::<String>()),
                });
            }
        }
    }
    Ok(created)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_names() {
        for ok in ["docker.io", "registry.k8s.io", "localhost_5000", "ghcr.io"] {
            assert!(is_harbor_project_name(ok), "{ok}");
        }
        for bad in ["", "Docker.io", "a..b", "-a", "a/b"] {
            assert!(!is_harbor_project_name(bad), "{bad}");
        }
    }
}

// SPDX-License-Identifier: Apache-2.0
//! Pinning a chart from a Helm repository for a catalog entry.
//!
//! The repository's `index.yaml` names the archive; kiti downloads it,
//! checks that it is the named chart and version (and matches the index's
//! digest, when it has one) and reports its sha256. Trust is placed at
//! this moment: review the chart before you commit the pin.

use std::fmt::Write as _;
use std::time::Duration;

use kiti_artifact::{Algorithm, Digest};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::ServiceError;

/// A chart archive pinned by digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PinnedChart {
    pub name: String,
    pub version: String,
    pub app_version: Option<String>,
    pub description: Option<String>,
    /// Archive location.
    pub url: Url,
    /// `sha256:<hex>` of the archive.
    pub digest: String,
}

impl PinnedChart {
    /// A catalog entry for it (YAML, to paste under `spec.services`).
    pub fn catalog_entry(&self) -> String {
        let mut out = format!("- name: {}\n  version: \"{}\"\n", self.name, self.version);
        if let Some(d) = self.description.as_deref().filter(|d| !d.is_empty()) {
            let _ = writeln!(
                out,
                "  description: {}",
                serde_json::to_string(d).expect("string serializes")
            );
        }
        let _ = write!(
            out,
            "  namespace: {}\n  chart:\n    url: {}\n    digest: {}\n",
            self.name, self.url, self.digest
        );
        out
    }
}

#[derive(Deserialize)]
struct Index {
    #[serde(default)]
    entries: std::collections::BTreeMap<String, Vec<IndexEntry>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexEntry {
    version: String,
    #[serde(default)]
    urls: Vec<String>,
    #[serde(default)]
    digest: Option<String>,
}

fn pin_err(message: impl Into<String>) -> ServiceError {
    ServiceError::Pin(message.into())
}

/// Where `index.yaml` says `chart` `version` is, and its digest if listed.
fn locate(
    repo: &Url,
    index: &str,
    chart: &str,
    version: &str,
) -> Result<(Url, Option<String>), ServiceError> {
    let idx: Index =
        serde_norway::from_str(index).map_err(|e| pin_err(format!("index.yaml: {e}")))?;
    let versions = idx
        .entries
        .get(chart)
        .ok_or_else(|| pin_err(format!("the repository has no chart `{chart}`")))?;
    let v = version.trim_start_matches('v');
    let e = versions
        .iter()
        .find(|e| e.version == version || e.version.trim_start_matches('v') == v)
        .ok_or_else(|| {
            let mut known: Vec<&str> = versions
                .iter()
                .map(|e| e.version.as_str())
                .take(10)
                .collect();
            known.sort_unstable();
            pin_err(format!(
                "chart `{chart}` has no version `{version}` (some: {})",
                known.join(", ")
            ))
        })?;
    let first = e
        .urls
        .first()
        .ok_or_else(|| pin_err(format!("`{chart}` {version} lists no URL")))?;
    let url = repo
        .join(first)
        .map_err(|e| pin_err(format!("URL `{first}`: {e}")))?;
    if !matches!(url.scheme(), "https" | "http") {
        return Err(pin_err(format!("unsupported URL `{url}` (http(s) only)")));
    }
    Ok((url, e.digest.clone()))
}

/// The repository URL as a directory (trailing `/`).
fn repo_dir(repo: &str) -> Result<Url, ServiceError> {
    if repo.starts_with("oci://") {
        return Err(pin_err(
            "OCI repositories need no pin helper: use `chart: {oci: <ref>@sha256:<digest>}`",
        ));
    }
    let mut s = repo.to_owned();
    if !s.ends_with('/') {
        s.push('/');
    }
    let u = Url::parse(&s).map_err(|e| pin_err(format!("repository URL `{repo}`: {e}")))?;
    if !matches!(u.scheme(), "https" | "http") {
        return Err(pin_err(format!("repository URL `{repo}`: http(s) only")));
    }
    Ok(u)
}

async fn get(client: &reqwest::Client, url: &Url, limit: u64) -> Result<Vec<u8>, ServiceError> {
    let shown = kiti_artifact::redact_url(url);
    let fail = |e: String| pin_err(format!("GET {shown}: {e}"));
    let mut resp = client
        .get(url.clone())
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| fail(e.without_url().to_string()))?;
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| fail(e.without_url().to_string()))?
    {
        out.extend_from_slice(&chunk);
        if out.len() as u64 > limit {
            return Err(fail(format!("larger than {limit} bytes")));
        }
    }
    Ok(out)
}

/// Pin `chart` `version` of the Helm repository at `repo`.
pub async fn pin_chart(
    repo: &str,
    chart: &str,
    version: &str,
) -> Result<PinnedChart, ServiceError> {
    let repo = repo_dir(repo)?;
    kiti_core::tls::ensure_crypto_provider();
    let builder = reqwest::Client::builder()
        .user_agent(format!("kiti/{}", kiti_core::VERSION))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_mins(1));
    let client =
        kiti_artifact::configure_proxy(builder, &kiti_artifact::ProxyConfig::Env, &[], |k| {
            std::env::var(k).ok()
        })
        .map_err(pin_err)?
        .build()
        .map_err(|e| pin_err(e.without_url().to_string()))?;
    let index_url = repo.join("index.yaml").expect("static path");
    let index = get(&client, &index_url, 64 * 1024 * 1024).await?;
    let index = String::from_utf8(index).map_err(|_| pin_err("index.yaml is not UTF-8"))?;
    let (url, listed) = locate(&repo, &index, chart, version)?;
    let data = get(&client, &url, kiti_helm::MAX_CHART_SIZE).await?;
    verify(chart, version, url, listed.as_deref(), &data)
}

fn verify(
    chart: &str,
    version: &str,
    url: Url,
    listed: Option<&str>,
    data: &[u8],
) -> Result<PinnedChart, ServiceError> {
    let digest = Digest::compute(Algorithm::Sha256, data).to_string();
    if let Some(l) = listed.filter(|l| !l.is_empty()) {
        let l = if l.contains(':') {
            l.to_owned()
        } else {
            format!("sha256:{l}")
        };
        if l != digest {
            return Err(pin_err(format!(
                "{url}: digest {digest} differs from the index's {l}"
            )));
        }
    }
    let dir = tempfile::tempdir().map_err(|e| pin_err(e.to_string()))?;
    let file = dir.path().join("chart.tgz");
    std::fs::write(&file, data).map_err(|e| pin_err(e.to_string()))?;
    let c = kiti_helm::Chart::load(&file)?;
    let m = &c.metadata;
    if m.name != chart || m.version.trim_start_matches('v') != version.trim_start_matches('v') {
        return Err(pin_err(format!(
            "{url} holds `{}` {}, not `{chart}` {version}",
            m.name, m.version
        )));
    }
    let opt = |s: &str| (!s.is_empty()).then(|| s.to_owned());
    Ok(PinnedChart {
        name: m.name.clone(),
        version: m.version.clone(),
        app_version: opt(&m.app_version),
        description: opt(&m.description),
        url,
        digest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const INDEX: &str = "apiVersion: v1
entries:
  demo:
    - version: 1.2.0
      urls: [charts/demo-1.2.0.tgz]
      digest: abc
    - version: 1.1.0
      urls: ['https://cdn.example/demo-1.1.0.tgz']
";

    #[test]
    fn locates_relative_and_absolute_urls() {
        let repo = repo_dir("https://charts.example/stable").unwrap();
        let (u, d) = locate(&repo, INDEX, "demo", "1.2.0").unwrap();
        assert_eq!(
            u.as_str(),
            "https://charts.example/stable/charts/demo-1.2.0.tgz"
        );
        assert_eq!(d.as_deref(), Some("abc"));
        let (u, _) = locate(&repo, INDEX, "demo", "v1.1.0").unwrap();
        assert_eq!(u.as_str(), "https://cdn.example/demo-1.1.0.tgz");
        assert!(locate(&repo, INDEX, "demo", "9").is_err());
        assert!(locate(&repo, INDEX, "nope", "1").is_err());
        assert!(repo_dir("oci://ghcr.io/x").is_err());
        assert!(repo_dir("file:///etc").is_err());
    }

    #[test]
    fn entry_snippet_parses_as_a_catalog_service() {
        let p = PinnedChart {
            name: "demo".into(),
            version: "1.2.0".into(),
            app_version: None,
            description: Some("A: demo".into()),
            url: Url::parse("https://charts.example/demo-1.2.0.tgz").unwrap(),
            digest: format!("sha256:{}", "a".repeat(64)),
        };
        let v: Vec<kiti_api::v1alpha1::CatalogService> =
            serde_norway::from_str(&p.catalog_entry()).unwrap();
        assert_eq!(v[0].chart.as_ref().unwrap().digest, Some(p.digest.clone()));
        assert_eq!(v[0].description.as_deref(), Some("A: demo"));
    }
}

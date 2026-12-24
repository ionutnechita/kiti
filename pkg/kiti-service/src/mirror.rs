// SPDX-License-Identifier: Apache-2.0
//! Pulling OCI charts into the workspace cache.

use std::path::{Path, PathBuf};

use kiti_oci::{Client, Reference};

use crate::ServiceError;

/// Pull an OCI Helm chart (pinned by digest) into the workspace cache,
/// keyed by digest. An existing file is reused.
pub async fn pull_chart(
    client: &Client,
    reference: &str,
    cache_dir: &Path,
) -> Result<PathBuf, ServiceError> {
    let r = Reference::parse(reference)?;
    let digest = r
        .digest()
        .ok_or_else(|| ServiceError::Catalog {
            origin: reference.to_owned(),
            message: "OCI charts must be pinned by digest".into(),
        })?
        .to_string();
    let dir = cache_dir.join("charts");
    kiti_core::fs::ensure_dir(&dir, kiti_core::fs::MODE_DIR_PRIVATE).map_err(|source| {
        ServiceError::Io {
            path: dir.clone(),
            source,
        }
    })?;
    let path = dir.join(format!("{}.tgz", digest.replace(':', "-")));
    if !path.exists() {
        client.pull_helm_chart(&r, &path).await?;
    }
    Ok(path)
}

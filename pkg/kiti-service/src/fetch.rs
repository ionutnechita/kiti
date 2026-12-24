// SPDX-License-Identifier: Apache-2.0
//! Getting a service's chart or manifests onto the Day-0 host.

use std::path::PathBuf;

use kiti_api::v1alpha1::ArtifactSource;
use kiti_artifact::{Cache, Digest, Downloader, DownloaderOptions};
use kiti_core::Workspace;

use crate::{ResolvedService, ServiceError};

/// The service's chart or manifests source.
pub fn source(svc: &ResolvedService) -> &ArtifactSource {
    svc.entry
        .chart
        .as_ref()
        .or(svc.entry.manifests.as_ref())
        .expect("catalog validated: one source")
}

/// Local path of a `url` or `path` source (downloaded into the workspace
/// cache and verified for `url`). `oci` sources are pulled by the caller.
pub async fn fetch_local(
    ws: &Workspace,
    svc: &ResolvedService,
) -> Result<Option<PathBuf>, ServiceError> {
    let src = source(svc);
    if let Some(p) = &src.path {
        return Ok(Some(match &svc.base_dir {
            Some(b) => b.join(p),
            None => p.clone(),
        }));
    }
    if let (Some(url), Some(d)) = (&src.url, &src.digest) {
        let digest: Digest = d.parse()?;
        let downloader = Downloader::new(DownloaderOptions::default())?;
        let path = Cache::new(ws.cache_dir())
            .get_or_fetch(&downloader, url, &digest)
            .await?;
        return Ok(Some(path));
    }
    Ok(None)
}

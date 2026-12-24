// SPDX-License-Identifier: Apache-2.0
//! Getting a service's chart or manifests onto the Day-0 host.

use std::path::PathBuf;

use kiti_api::v1alpha1::ArtifactSource;
use kiti_artifact::{Cache, Digest, Downloader};
use kiti_config::LoadedKit;
use kiti_core::Workspace;

use crate::{ResolvedService, ServiceError};

/// The service's chart or manifests source; `None` for a service made
/// only of executor steps.
pub fn source(svc: &ResolvedService) -> Option<&ArtifactSource> {
    svc.entry.chart.as_ref().or(svc.entry.manifests.as_ref())
}

/// Local path of a `url` or `path` source (downloaded into the workspace
/// cache and verified for `url`). `oci` sources are pulled by the caller.
/// Downloads go through the kit's `spec.host.proxy` (the environment's
/// proxy when unset).
pub async fn fetch_local(
    loaded: &LoadedKit,
    svc: &ResolvedService,
) -> Result<Option<PathBuf>, ServiceError> {
    let Some(src) = source(svc) else {
        return Ok(None);
    };
    let ws = &Workspace::new(&loaded.base_dir);
    if let Some(p) = &src.path {
        return Ok(Some(match &svc.base_dir {
            Some(b) => b.join(p),
            None => match crate::catalog::builtin_file(p) {
                Some(text) => write_builtin(ws, p, text)?,
                None => p.clone(),
            },
        }));
    }
    if let (Some(url), Some(d)) = (&src.url, &src.digest) {
        let digest: Digest = d.parse()?;
        let opts = kiti_day0::download_options(&loaded.kit, &loaded.base_dir)?;
        let downloader = Downloader::new(opts)?;
        let path = Cache::new(ws.cache_dir())
            .get_or_fetch(&downloader, url, &digest)
            .await?;
        return Ok(Some(path));
    }
    Ok(None)
}

/// A built-in catalog file, copied below the workspace cache.
fn write_builtin(
    ws: &Workspace,
    path: &std::path::Path,
    text: &str,
) -> Result<PathBuf, ServiceError> {
    let out = ws.cache_dir().join("builtin").join(path);
    let io = |source| ServiceError::Io {
        path: out.clone(),
        source,
    };
    if std::fs::read_to_string(&out).ok().as_deref() != Some(text) {
        if let Some(dir) = out.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        std::fs::write(&out, text).map_err(io)?;
    }
    Ok(out)
}

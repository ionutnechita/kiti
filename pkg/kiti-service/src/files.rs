// SPDX-License-Identifier: Apache-2.0
//! `pushFile` commands of executor specs run for a kit, and where such a
//! run keeps temporary files.

use std::sync::Arc;

use kiti_config::LoadedKit;
use kiti_core::Workspace;
use kiti_executor::{FilePusher, Staging};

use crate::ServiceError;

/// Staging for one executor run, in the workspace cache.
pub fn staging(loaded: &LoadedKit) -> Staging {
    Staging::new(Workspace::new(&loaded.base_dir).cache_dir())
}

/// A pusher for `pushFile` commands into the kit's registry, with files of
/// nodes in `staging`; `None` before `kiti init` (read-only: never creates
/// a password).
pub fn file_pusher(
    loaded: &LoadedKit,
    staging: &Staging,
) -> Result<Option<FilePusher>, ServiceError> {
    let Some(access) = kiti_day0::existing_registry_access(loaded)? else {
        return Ok(None);
    };
    let access = Arc::new(access);
    Ok(Some(FilePusher {
        staging: staging.clone(),
        push: Arc::new(move |file, name, artifact| {
            let access = access.clone();
            Box::pin(async move {
                kiti_day0::push_artifact(&access, &file, name.as_deref(), &artifact)
                    .await
                    .map(|p| format!("{}@{}", p.target, p.digest))
                    .map_err(|e| e.to_string())
            })
        }),
    }))
}

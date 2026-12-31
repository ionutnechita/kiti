// SPDX-License-Identifier: Apache-2.0
//! Files (firmware, models, disk images, configuration bundles) in the
//! Day-0 registry, as OCI artifacts at `<registry>/files/<name>`: a prefix
//! of their own, which no mirrored image (`<registry>/<source-host>/…`) has.

use std::path::Path;

use kiti_oci::{OciError, PulledFile, PushedFile, Reference};

use crate::{Day0Error, RegistryAccess};

/// First path segment of every file artifact's repository.
pub const FILES_PREFIX: &str = "files";

/// Push the file at `path` as `artifact` (`name[:tag]`). `name` is the file
/// name recorded in it.
pub async fn push_artifact(
    access: &RegistryAccess,
    path: &Path,
    name: Option<&str>,
    artifact: &str,
) -> Result<PushedFile, Day0Error> {
    let r = file_reference(&access.host, artifact)?;
    if r.digest().is_some() {
        return Err(OciError::InvalidTarget {
            target: r.to_string(),
            reason: "a file is pushed to a tag, not to a digest",
        }
        .into());
    }
    let client = crate::oci_client(access)?;
    crate::mirror::ensure_projects(access, std::iter::once(&r)).await?;
    tracing::info!(file = %path.display(), target = %r, "pushing file");
    Ok(client.push_file(&r, path, name).await?)
}

/// Download `artifact` (`name[:tag|@digest]`) to the file `dest`, or into
/// the directory `dest` (see [`kiti_oci::Client::pull_file`]).
pub async fn pull_artifact(
    access: &RegistryAccess,
    artifact: &str,
    dest: &Path,
    force: bool,
) -> Result<PulledFile, Day0Error> {
    let r = file_reference(&access.host, artifact)?;
    Ok(crate::oci_client(access)?
        .pull_file(&r, dest, force)
        .await?)
}

/// `artifact` under [`FILES_PREFIX`] of the registry at `host`. The full
/// reference `push_artifact` returned is accepted too.
fn file_reference(host: &str, artifact: &str) -> Result<Reference, OciError> {
    let prefix = format!("{host}/{FILES_PREFIX}/");
    let name = artifact.strip_prefix(&prefix).unwrap_or(artifact);
    Reference::parse(&format!("{prefix}{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_stay_under_the_prefix() {
        let host = "10.0.0.1:9000";
        let d = format!("sha256:{}", "a".repeat(64));
        for (name, want) in [
            ("fw", "10.0.0.1:9000/files/fw:latest".to_owned()),
            ("fw/bios:1.2", "10.0.0.1:9000/files/fw/bios:1.2".to_owned()),
            (
                "10.0.0.1:9000/files/fw:1",
                "10.0.0.1:9000/files/fw:1".to_owned(),
            ),
            (&format!("fw@{d}"), format!("10.0.0.1:9000/files/fw@{d}")),
            // Not another registry.
            (
                "docker.io/library/nginx:1",
                "10.0.0.1:9000/files/docker.io/library/nginx:1".to_owned(),
            ),
        ] {
            assert_eq!(file_reference(host, name).unwrap().to_string(), want);
        }
        for bad in [
            "",
            ":1",
            "/fw",
            "../docker.io/library/nginx",
            "a/../../b",
            "Fw",
            "fw:a b",
            "fw@sha256:12",
            "oci://evil.example/x",
            "other:5000/files/fw",
            "fw?x=1",
        ] {
            assert!(file_reference(host, bad).is_err(), "{bad}");
        }
    }
}

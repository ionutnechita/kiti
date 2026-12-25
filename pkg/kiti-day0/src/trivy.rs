// SPDX-License-Identifier: Apache-2.0
//! Trivy's databases for Harbor's scanner, so scans work offline.
//!
//! Each database (pinned by digest) is mirrored into the Day-0 registry,
//! then its layer is pulled back from there (verified) and unpacked into the
//! adapter's cache. The adapter runs with `skip_update` and `offline_scan`,
//! so it never reaches the internet. A different pin in the kit refreshes
//! the database at the next `init`; an unchanged one costs nothing.

use std::collections::{BTreeMap, BTreeSet};

use kiti_config::LoadedKit;
use kiti_core::fs::{MODE_PUBLIC, write_atomic};
use kiti_oci::{Mirror, Reference};
use kiti_registry::{Harbor, TRIVY_DB, TRIVY_JAVA_DB, TrivyDb};

use crate::error::io;
use crate::{Day0Error, mirror_images, oci_client, registry_access};

/// Records which pin each cache directory holds (below the Harbor root).
const MARKER: &str = "trivy-db.json";

/// The databases of `loaded` with their pins (the kit's, or the built-in).
pub(crate) fn trivy_dbs(loaded: &LoadedKit) -> [(TrivyDb, String); 2] {
    let reg = &loaded.kit.spec.registry;
    [
        (TRIVY_DB, reg.trivy_db.clone()),
        (TRIVY_JAVA_DB, reg.trivy_java_db.clone()),
    ]
    .map(|(db, pin)| (db, pin.unwrap_or_else(|| db.reference.to_owned())))
}

/// Put the pinned databases into the registry and `harbor`'s scanner cache;
/// returns the references unpacked now (empty when all were current).
pub(crate) async fn seed(loaded: &LoadedKit, harbor: &Harbor) -> Result<Vec<String>, Day0Error> {
    let marker = harbor.layout().root().join(MARKER);
    let mut seeded: BTreeMap<String, String> = std::fs::read(&marker)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let todo: Vec<_> = trivy_dbs(loaded)
        .into_iter()
        .filter(|(db, pin)| seeded.get(db.dir) != Some(pin))
        .collect();
    if todo.is_empty() {
        return Ok(Vec::new());
    }
    let access = registry_access(loaded)?;
    let client = oci_client(&access)?;
    let mirror = Mirror::new(&access.host)?;
    let mut done = Vec::new();
    for (db, pin) in todo {
        let src = Reference::parse(&pin)?;
        let Some(digest) = src.digest().cloned() else {
            return Err(Day0Error::Unsupported(
                "a Trivy database not pinned by digest",
            ));
        };
        let local = mirror.rewrite(&src)?.without_tag().with_digest(digest);
        // Already in the registry (an earlier run, `kiti image import`):
        // no upstream access needed. Harbor answers 401, not 404, for a
        // repository of a project that does not exist yet.
        crate::mirror::ensure_projects(&access, std::iter::once(&local)).await?;
        if client.head_manifest(&local).await?.is_none() {
            mirror_images(&client, &access, &BTreeSet::from([pin.clone()])).await?;
        }
        let layer = harbor.layout().root().join(format!(".{}.tar.gz", db.dir));
        let unpacked = async {
            client.pull_artifact_layer(&local, db.layer, &layer).await?;
            harbor.unpack_trivy_db(&layer, &db).await?;
            Ok::<_, Day0Error>(())
        }
        .await;
        let _ = std::fs::remove_file(&layer);
        unpacked?;
        tracing::info!(database = %pin, "Trivy database unpacked into the scanner cache");
        seeded.insert(db.dir.to_owned(), pin.clone());
        let json = serde_json::to_vec_pretty(&seeded).expect("marker serializes");
        write_atomic(&marker, &json, MODE_PUBLIC).map_err(io(&marker))?;
        done.push(pin);
    }
    Ok(done)
}

// SPDX-License-Identifier: Apache-2.0
//! Helm's `.Release.Revision`.
//!
//! Helm counts every upgrade. kiti counts the ones that change something, so
//! that deploying twice leaves the cluster as it is even if a chart uses the
//! number (usually to name a Job, which cannot be changed, anew).

use std::path::Path;

use kiti_kube::{InventoryRecord, Revision};
use serde_json::json;
use sha2::{Digest as _, Sha256};

use crate::{ResolvedService, ServiceError, with_placeholders};

/// The record is a `ConfigMap` many may read, and the values may hold a
/// password in plain text: a slow hash keeps it from being guessed there.
const COST: u32 = 10;

/// The revision this deploy of `svc`, from the chart at `local`, is.
/// `record` is from the deploy before. Secrets count by reference: a new
/// secret under the same name is the same revision.
pub(crate) fn next(
    svc: &ResolvedService,
    local: &Path,
    record: Option<&InventoryRecord>,
) -> Result<Revision, ServiceError> {
    let input = input(svc, local)?;
    let known = record.and_then(|r| r.revision.as_ref());
    if let Some(k) = known
        && bcrypt::verify(&input, &k.input).unwrap_or(false)
    {
        return Ok(k.clone());
    }
    Ok(Revision {
        number: match record {
            // A first installation stays the first until it is finished.
            Some(r) if !r.incomplete => known.map_or(1, |k| k.number) + 1,
            _ => 1,
        },
        input: bcrypt::hash(&input, COST).expect("the cost is valid and the input short"),
    })
}

/// A digest of what the service is made from.
fn input(svc: &ResolvedService, local: &Path) -> Result<String, ServiceError> {
    let mut h = Sha256::new();
    let entry = &svc.entry;
    let what = json!([
        entry.name,
        entry.version,
        svc.namespace,
        entry.patches,
        with_placeholders(&svc.values),
    ]);
    h.update(what.to_string());
    add_files(&mut h, local).map_err(|source| ServiceError::Io {
        path: local.to_owned(),
        source,
    })?;
    Ok(hex::encode(h.finalize()))
}

/// Add the chart: an archive, or a directory with the names of its files.
fn add_files(h: &mut Sha256, path: &Path) -> std::io::Result<()> {
    if !path.is_dir() {
        let data = std::fs::read(path)?;
        h.update((data.len() as u64).to_le_bytes());
        h.update(data);
        return Ok(());
    }
    let mut entries = std::fs::read_dir(path)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    h.update((entries.len() as u64).to_le_bytes());
    for e in entries {
        let name = e.file_name();
        h.update((name.len() as u64).to_le_bytes());
        h.update(name.as_encoded_bytes());
        add_files(h, &e.path())?;
    }
    Ok(())
}

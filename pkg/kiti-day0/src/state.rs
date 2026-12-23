// SPDX-License-Identifier: Apache-2.0
use std::net::IpAddr;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::Day0Error;
use crate::error::io;

/// File (below the workspace run dir) recording what `init` set up.
pub const DAY0_STATE_FILE: &str = "day0.json";

/// Non-confidential facts later phases need (no secrets).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Day0State {
    pub kit: String,
    pub workspace_id: String,
    pub host_address: IpAddr,
    pub ca_spki_sha256: String,
    /// `host:port` (no scheme) of the registry nodes pull from.
    pub registry: String,
    pub registry_username: String,
}

impl Day0State {
    pub fn load(run_dir: &Path) -> Result<Option<Self>, Day0Error> {
        let p = run_dir.join(DAY0_STATE_FILE);
        match std::fs::read(&p) {
            Ok(b) => serde_json::from_slice(&b)
                .map(Some)
                .map_err(|e| Day0Error::Io {
                    path: p,
                    source: std::io::Error::other(e),
                }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io(&p)(e)),
        }
    }

    pub(crate) fn save(&self, run_dir: &Path) -> Result<(), Day0Error> {
        let p = run_dir.join(DAY0_STATE_FILE);
        let mut data = serde_json::to_vec_pretty(self).expect("state serializes");
        data.push(b'\n');
        kiti_core::fs::write_atomic(&p, &data, kiti_core::fs::MODE_PUBLIC).map_err(io(&p))
    }
}

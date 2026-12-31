// SPDX-License-Identifier: Apache-2.0
//! The per-workflow state file: what completed, with which input.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::PathBuf;

use kiti_core::Workspace;
use kiti_core::fs::{MODE_DIR_PRIVATE, MODE_SECRET, ensure_dir, write_atomic};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::WorkflowError;

const FORMAT: u32 = 1;

/// The last recorded result of one step.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepRecord {
    pub plugin: String,
    /// SHA-256 of the plugin name and the rendered input.
    pub input_sha256: String,
    pub ok: bool,
    /// Absent for failed and confidential steps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outputs: Option<Value>,
    /// Seconds since the Unix epoch.
    pub finished_at: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateFile {
    pub format: u32,
    pub workflow: String,
    /// The last run has not come to the end of its steps: it was cancelled
    /// or killed, or it is still running.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unfinished: bool,
    pub steps: BTreeMap<String, StepRecord>,
}

/// Directory holding workflow state in `ws`.
pub(crate) fn dir(ws: &Workspace) -> PathBuf {
    ws.run_dir().join("workflows")
}

impl StateFile {
    pub fn path(ws: &Workspace, workflow: &str) -> PathBuf {
        dir(ws).join(format!("{workflow}.json"))
    }

    /// Load the state of `workflow`; a missing file is an empty state.
    pub fn load(ws: &Workspace, workflow: &str) -> Result<Self, WorkflowError> {
        let path = Self::path(ws, workflow);
        let bad = |message: String| WorkflowError::State {
            path: path.clone(),
            message,
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::new(workflow));
            }
            Err(e) => return Err(bad(e.to_string())),
        };
        let state: Self = serde_json::from_str(&text).map_err(|e| bad(e.to_string()))?;
        if state.format != FORMAT || state.workflow != workflow {
            return Err(bad(format!(
                "format {} for `{}` (expected format {FORMAT} for `{workflow}`)",
                state.format, state.workflow
            )));
        }
        Ok(state)
    }

    pub fn new(workflow: &str) -> Self {
        Self {
            format: FORMAT,
            workflow: workflow.to_owned(),
            unfinished: false,
            steps: BTreeMap::new(),
        }
    }

    /// Write atomically, readable by the owner only (outputs may describe
    /// the environment in detail).
    pub fn save(&self, ws: &Workspace) -> Result<(), WorkflowError> {
        let path = Self::path(ws, &self.workflow);
        let bad = |e: std::io::Error| WorkflowError::State {
            path: path.clone(),
            message: e.to_string(),
        };
        ensure_dir(&dir(ws), MODE_DIR_PRIVATE).map_err(bad)?;
        let mut data = serde_json::to_vec_pretty(self).expect("state serializes");
        data.push(b'\n');
        write_atomic(&path, &data, MODE_SECRET).map_err(bad)
    }
}

/// Hash identifying "this plugin with this input".
pub(crate) fn input_hash(plugin: &str, input: &Value) -> String {
    let mut h = Sha256::new();
    h.update(plugin.as_bytes());
    h.update([0]);
    // serde_json maps are ordered by key, so this is canonical.
    h.update(serde_json::to_vec(input).expect("value serializes"));
    hex::encode(h.finalize())
}

/// An exclusive lock on a workflow's state, held for the whole run.
#[derive(Debug)]
pub(crate) struct RunLock(#[expect(dead_code, reason = "held for its lock")] File);

impl RunLock {
    pub(crate) fn acquire(ws: &Workspace, workflow: &str) -> Result<Self, WorkflowError> {
        let d = dir(ws);
        let path = d.join(format!("{workflow}.lock"));
        let bad = |e: std::io::Error| WorkflowError::State {
            path: path.clone(),
            message: e.to_string(),
        };
        ensure_dir(&d, MODE_DIR_PRIVATE).map_err(bad)?;
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(bad)?;
        match file.try_lock() {
            Ok(()) => Ok(Self(file)),
            Err(std::fs::TryLockError::WouldBlock) => {
                Err(WorkflowError::Locked(workflow.to_owned()))
            }
            Err(std::fs::TryLockError::Error(e)) => Err(bad(e)),
        }
    }
}

pub(crate) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

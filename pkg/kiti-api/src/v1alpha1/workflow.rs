// SPDX-License-Identifier: Apache-2.0
//! Workflows: a graph of plugin invocations.
//!
//! Each step `uses` a plugin and passes it `with` (templated JSON). A step
//! depends on the steps it lists in `needs` **and** on every step whose
//! outputs it references (`steps.<id>.outputs…`), so ordering never has to
//! be duplicated by hand. Independent steps run concurrently.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::Metadata;

/// `kind` of a [`Workflow`] document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum WorkflowKind {
    Workflow,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Workflow {
    pub api_version: String,
    pub kind: WorkflowKind,
    pub metadata: Metadata,
    pub spec: WorkflowSpec,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowSpec {
    /// Maximum steps running at the same time.
    #[serde(default = "default_concurrency")]
    pub concurrency: usize,
    /// Parameters, available to templates as `vars.<name>`; overridden
    /// with `--var name=value`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, WorkflowInput>,
    /// External plugin executables the steps may use, each pinned by
    /// digest. kiti runs nothing that is not listed here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<WorkflowPlugin>,
    pub steps: Vec<WorkflowStep>,
}

/// An external plugin executable (see `doc/plugins.md`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowPlugin {
    /// Path of the executable; relative paths resolve against the
    /// workflow's directory. Never looked up in `PATH`.
    pub path: PathBuf,
    /// SHA-256 of the file, 64 lowercase hex characters. Checked before
    /// every start of the executable.
    pub sha256: String,
}

fn default_concurrency() -> usize {
    4
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Value used when not given; inputs without a default are required.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowStep {
    /// Identifier: lowercase letters, digits and `_`, starting with a
    /// letter (it is used in expressions as `steps.<id>`).
    pub id: String,
    /// Plugin name, e.g. `core.download`.
    pub uses: String,
    /// Plugin input. Strings are templates; a string that is a single
    /// `{{ expression }}` keeps the expression's type (number, list, …).
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub with: serde_json::Value,
    /// Explicit dependencies, in addition to those inferred from references.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    /// Expression; the step is skipped when false.
    #[serde(default, rename = "if", skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(
        default,
        with = "humantime_serde",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<String>")]
    pub timeout: Option<Duration>,
    /// Extra attempts after a retryable failure.
    #[serde(default)]
    pub retries: u32,
    /// Outputs are never written to the state file (and the step therefore
    /// always runs again).
    #[serde(default)]
    pub confidential: bool,
}

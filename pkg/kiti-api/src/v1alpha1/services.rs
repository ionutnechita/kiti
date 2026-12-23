// SPDX-License-Identifier: Apache-2.0
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Services installed on the cluster after it is up.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Services {
    /// Service catalogs (paths or URLs). The built-in catalog is always
    /// available; later catalogs override earlier entries by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub catalogs: Vec<String>,
    /// Services to install, in order. Removing an entry uninstalls it on
    /// the next `kiti service deploy`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected: Vec<ServiceSelection>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceSelection {
    /// Catalog entry name.
    pub name: String,
    /// Set to `false` in a layer to drop a service selected below it.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Override the catalog version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    /// Values merged over the catalog defaults (Helm values for charts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<serde_json::Value>,
    /// How long to wait for the service to become ready (`5m`, `90s`).
    #[serde(
        default,
        with = "humantime_serde",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<String>")]
    pub timeout: Option<Duration>,
}

fn yes() -> bool {
    true
}

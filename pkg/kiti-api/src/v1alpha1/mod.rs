// SPDX-License-Identifier: Apache-2.0
//! `kiti.dev/v1alpha1` — first, unstable API version.

mod catalog;
mod cluster;
mod executor;
mod extensions;
mod host;
mod node;
mod os;
mod registry;
mod services;
mod workflow;

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use catalog::*;
pub use cluster::*;
pub use executor::*;
pub use extensions::*;
pub use host::*;
pub use node::*;
pub use os::*;
pub use registry::*;
pub use services::*;
pub use workflow::*;

/// The `apiVersion` of every document in this module.
pub const API_VERSION: &str = "kiti.dev/v1alpha1";

/// `kind` of a [`Kit`] document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum KitKind {
    Kit,
}

/// A kit: the complete, declarative description of what kiti builds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Kit {
    /// Must be `kiti.dev/v1alpha1`.
    pub api_version: String,
    pub kind: KitKind,
    /// Other kit files layered *below* this one, in order. Relative paths
    /// are resolved against this file's directory. Consumed by the loader.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imports: Vec<String>,
    pub metadata: Metadata,
    pub spec: KitSpec,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Metadata {
    /// DNS-1123 label identifying the kit (and, by default, the cluster).
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KitSpec {
    /// The Day-0 host kiti runs on.
    #[serde(default)]
    pub host: Host,
    /// Local (or external) registry that mirrors every image and artifact.
    #[serde(default)]
    pub registry: Registry,
    /// Settings every node of `nodes` inherits; a node's own values win.
    /// Applied by the loader, so `nodes` already holds the result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_defaults: Option<NodeDefaults>,
    /// Machines that become cluster nodes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<Node>,
    /// Optional bare-metal OS provisioning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<Os>,
    pub cluster: Cluster,
    #[serde(default)]
    pub services: Services,
    #[serde(default)]
    pub extensions: Extensions,
}

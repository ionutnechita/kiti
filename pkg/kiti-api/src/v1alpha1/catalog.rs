// SPDX-License-Identifier: Apache-2.0
//! Service catalogs: what can be installed on a cluster, pinned by digest.

use std::path::PathBuf;
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use url::Url;

use super::Metadata;

/// `kind` of a [`ServiceCatalog`] document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum ServiceCatalogKind {
    ServiceCatalog,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceCatalog {
    pub api_version: String,
    pub kind: ServiceCatalogKind,
    pub metadata: Metadata,
    pub spec: ServiceCatalogSpec,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceCatalogSpec {
    pub services: Vec<CatalogService>,
}

/// One installable version of a service. A catalog may list several
/// versions of the same name; the first is the default.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CatalogService {
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Namespace installed into (overridable per kit).
    pub namespace: String,
    /// A Helm chart; exactly one of `chart` and `manifests`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chart: Option<ArtifactSource>,
    /// Plain Kubernetes manifests (multi-document YAML).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifests: Option<ArtifactSource>,
    /// Default values (charts) merged under the kit's values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<serde_json::Value>,
    /// Images used at run time but not named in the manifests (pulled by
    /// operators, hooks, …); mirrored like the others.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    /// Services that must be deployed first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    /// Default readiness timeout (`5m`).
    #[serde(
        default,
        with = "humantime_serde",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<String>")]
    pub timeout: Option<Duration>,
}

/// Where an artifact comes from: exactly one of `oci`, `url` (with
/// `digest`) or `path`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArtifactSource {
    /// OCI reference pinned by digest: `registry/repo:tag@sha256:…`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oci: Option<String>,
    /// HTTP(S) location; requires `digest`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<Url>,
    /// `sha256:<hex>` of the file at `url`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    /// File or directory, relative to the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
}

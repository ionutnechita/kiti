// SPDX-License-Identifier: Apache-2.0
//! Service catalogs: what can be installed on a cluster, pinned by digest.

use std::collections::BTreeMap;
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
    /// Values per cluster provider (`kind`, `rke2`, `kubeadm`, `capi`),
    /// merged over `values` and under the kit's values.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_values: BTreeMap<String, serde_json::Value>,
    /// Cluster providers the service works on; empty means every provider.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<String>,
    /// Changes to rendered objects, e.g. to pin the images of plain
    /// manifests by digest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patches: Vec<ObjectPatch>,
    /// Images used at run time but not named in the manifests (pulled by
    /// operators, hooks, …); mirrored like the others.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    /// Executor specs run for the service (paths relative to the catalog):
    /// with `chart`/`manifests`, or alone for a service made only of steps
    /// on the Day-0 host and the nodes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor: Option<ServiceExecutor>,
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

/// A patch merged into every rendered object of `kind` and `name`
/// (and `namespace`, when set): maps merge deeply, lists of maps that all
/// have a `name` merge by name (`containers`, `env`), other values replace.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectPatch {
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    pub patch: serde_json::Value,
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

/// Executor specs of a catalog service. Templates see the kit context plus
/// `vars.service`, `vars.namespace`, `vars.version` and `vars.values` (the
/// service's values; secrets resolved at `deploy`, placeholders at `build`
/// — use them in `env:`, which is never logged).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceExecutor {
    /// Run by `kiti service build` before images are mirrored (e.g. build
    /// an image and `pushImage` it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<PathBuf>,
    /// Run by `kiti service deploy` once the service's objects are ready.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deploy: Option<PathBuf>,
    /// Run when the service is removed, before its objects are deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remove: Option<PathBuf>,
}

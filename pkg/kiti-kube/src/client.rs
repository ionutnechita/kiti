// SPDX-License-Identifier: Apache-2.0
use std::{fmt, path::Path, sync::Arc};

use k8s_openapi::{api::core::v1::Secret, apimachinery::pkg::version::Info};
use kube::{
    Api,
    api::{ApiResource, DynamicObject, GroupVersionKind},
    config::{KubeConfigOptions, Kubeconfig},
    discovery::{ApiCapabilities, Discovery, Scope},
};
use secrecy::SecretSlice;
use tokio::sync::RwLock;

use crate::{KubeError, ObjectRef, error::is_not_found};

/// A Kubernetes API client with a per-client discovery cache.
///
/// Discovery runs lazily on the first kind lookup and is refreshed
/// automatically when a kind is not found (e.g. right after a CRD was
/// installed), or explicitly with [`KubeClient::refresh_discovery`].
pub struct KubeClient {
    client: kube::Client,
    discovery: RwLock<Option<Arc<Discovery>>>,
}

impl fmt::Debug for KubeClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KubeClient")
            .field("default_namespace", &self.client.default_namespace())
            .finish_non_exhaustive()
    }
}

/// A resolved kind: its API resource and capabilities (scope, verbs).
#[derive(Debug, Clone)]
pub struct ResolvedKind {
    /// API resource (group, version, kind, plural).
    pub resource: ApiResource,
    /// Scope and supported operations.
    pub capabilities: ApiCapabilities,
}

impl ResolvedKind {
    /// `true` for namespaced kinds.
    pub fn namespaced(&self) -> bool {
        matches!(self.capabilities.scope, Scope::Namespaced)
    }
}

impl KubeClient {
    /// Builds a client from the kubeconfig file at `path`, using `context` or
    /// the file's current context.
    pub async fn from_kubeconfig_file(
        path: &Path,
        context: Option<&str>,
    ) -> Result<Self, KubeError> {
        let text =
            tokio::fs::read_to_string(path)
                .await
                .map_err(|source| KubeError::KubeconfigRead {
                    path: path.to_owned(),
                    source,
                })?;
        let kubeconfig = Kubeconfig::from_yaml(&text).map_err(|source| KubeError::Kubeconfig {
            source_name: Some(path.display().to_string()),
            source,
        })?;
        Self::from_kubeconfig(kubeconfig, context, Some(path.display().to_string())).await
    }

    /// Builds a client from in-memory kubeconfig YAML.
    pub async fn from_kubeconfig_yaml(
        yaml: &str,
        context: Option<&str>,
    ) -> Result<Self, KubeError> {
        let kubeconfig = Kubeconfig::from_yaml(yaml).map_err(|source| KubeError::Kubeconfig {
            source_name: None,
            source,
        })?;
        Self::from_kubeconfig(kubeconfig, context, None).await
    }

    /// Builds a client from the user's default kubeconfig (`$KUBECONFIG`, else
    /// `~/.kube/config`). Only for commands where the user asked for it.
    pub async fn from_user_kubeconfig(context: Option<&str>) -> Result<Self, KubeError> {
        let kubeconfig = Kubeconfig::read().map_err(|source| KubeError::Kubeconfig {
            source_name: Some("$KUBECONFIG or ~/.kube/config".into()),
            source,
        })?;
        Self::from_kubeconfig(kubeconfig, context, None).await
    }

    async fn from_kubeconfig(
        kubeconfig: Kubeconfig,
        context: Option<&str>,
        source_name: Option<String>,
    ) -> Result<Self, KubeError> {
        let options = KubeConfigOptions {
            context: context.map(str::to_owned),
            ..KubeConfigOptions::default()
        };
        let config = kube::Config::from_custom_kubeconfig(kubeconfig, &options)
            .await
            .map_err(|source| KubeError::Kubeconfig {
                source_name,
                source,
            })?;
        let client = {
            kiti_core::tls::ensure_crypto_provider();
            kube::Client::try_from(config)
        }
        .map_err(|source| KubeError::Client { source })?;
        Ok(Self::from_client(client))
    }

    /// Wraps an existing `kube` client.
    pub fn from_client(client: kube::Client) -> Self {
        Self {
            client,
            discovery: RwLock::new(None),
        }
    }

    /// The underlying `kube` client, for typed requests this crate does not wrap.
    pub fn client(&self) -> &kube::Client {
        &self.client
    }

    /// Namespace of the kubeconfig context (or `default`).
    pub fn default_namespace(&self) -> &str {
        self.client.default_namespace()
    }

    /// API server version (`/version`).
    pub async fn server_version(&self) -> Result<Info, KubeError> {
        self.client
            .apiserver_version()
            .await
            .map_err(|e| KubeError::api("version", "/version", e))
    }

    /// Re-runs API discovery and replaces the cache.
    pub async fn refresh_discovery(&self) -> Result<(), KubeError> {
        let fresh = match Discovery::new(self.client.clone()).run_aggregated().await {
            Ok(d) => d,
            Err(err) => {
                tracing::debug!(error = %err, "aggregated discovery failed, falling back");
                Discovery::new(self.client.clone())
                    .run()
                    .await
                    .map_err(|source| KubeError::Discovery { source })?
            }
        };
        *self.discovery.write().await = Some(Arc::new(fresh));
        Ok(())
    }

    async fn lookup(&self, gvk: &GroupVersionKind) -> Option<ResolvedKind> {
        let guard = self.discovery.read().await;
        let (resource, capabilities) = guard.as_ref()?.resolve_gvk(gvk)?;
        Some(ResolvedKind {
            resource,
            capabilities,
        })
    }

    /// Resolves a kind through the discovery cache, refreshing it once on a miss.
    pub async fn resolve(&self, gvk: &GroupVersionKind) -> Result<ResolvedKind, KubeError> {
        if let Some(found) = self.lookup(gvk).await {
            return Ok(found);
        }
        self.refresh_discovery().await?;
        self.lookup(gvk)
            .await
            .ok_or_else(|| KubeError::UnknownKind {
                api_version: gvk_api_version(gvk),
                kind: gvk.kind.clone(),
            })
    }

    /// Like [`resolve`](Self::resolve) but `Ok(None)` for unknown kinds.
    pub(crate) async fn resolve_opt(
        &self,
        gvk: &GroupVersionKind,
    ) -> Result<Option<ResolvedKind>, KubeError> {
        match self.resolve(gvk).await {
            Ok(r) => Ok(Some(r)),
            Err(KubeError::UnknownKind { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Dynamic API handle for one object reference.
    pub(crate) fn api_for(
        &self,
        kind: &ResolvedKind,
        namespace: Option<&str>,
    ) -> Api<DynamicObject> {
        match (kind.namespaced(), namespace) {
            (true, Some(ns)) => Api::namespaced_with(self.client.clone(), ns, &kind.resource),
            _ => Api::all_with(self.client.clone(), &kind.resource),
        }
    }

    /// Fetches an object; `Ok(None)` when it (or its kind) does not exist.
    pub async fn get(&self, r: &ObjectRef) -> Result<Option<DynamicObject>, KubeError> {
        let Some(kind) = self.resolve_opt(&r.gvk()).await? else {
            return Ok(None);
        };
        self.api_for(&kind, r.namespace.as_deref())
            .get_opt(&r.name)
            .await
            .map_err(|e| KubeError::api("get", r, e))
    }

    /// Merge-patches the `status` subresource of an object with `status`.
    pub async fn patch_status(
        &self,
        r: &ObjectRef,
        status: serde_json::Value,
    ) -> Result<(), KubeError> {
        let kind = self.resolve(&r.gvk()).await?;
        let patch = kube::api::Patch::Merge(serde_json::json!({ "status": status }));
        self.api_for(&kind, r.namespace.as_deref())
            .patch_status(&r.name, &kube::api::PatchParams::default(), &patch)
            .await
            .map_err(|e| KubeError::api("patch status", r, e))?;
        Ok(())
    }

    /// Lists objects of a kind, in `namespace` or across all namespaces
    /// (`None`); `Ok(None)` when the kind does not exist.
    pub async fn list(
        &self,
        api_version: &str,
        kind: &str,
        namespace: Option<&str>,
    ) -> Result<Option<Vec<DynamicObject>>, KubeError> {
        let r = ObjectRef::new(api_version, kind, namespace, "");
        let Some(k) = self.resolve_opt(&r.gvk()).await? else {
            return Ok(None);
        };
        let api = self.api_for(&k, namespace);
        let list = api
            .list(&kube::api::ListParams::default())
            .await
            .map_err(|e| KubeError::api("list", format!("{api_version} {kind}"), e))?;
        Ok(Some(list.items))
    }

    /// Every kind in the discovery cache, each in its most stable version.
    pub(crate) async fn served_kinds(&self) -> Vec<ResolvedKind> {
        let guard = self.discovery.read().await;
        guard
            .iter()
            .flat_map(|d| d.groups())
            .flat_map(kube::discovery::ApiGroup::resources_by_stability)
            .map(|(resource, capabilities)| ResolvedKind {
                resource,
                capabilities,
            })
            .collect()
    }

    /// Every served group/version and group/version/Kind (`v1`,
    /// `apps/v1`, `apps/v1/Deployment`), as Helm's
    /// `.Capabilities.APIVersions` lists them.
    pub async fn api_versions(&self) -> Result<Vec<String>, KubeError> {
        if self.discovery.read().await.is_none() {
            self.refresh_discovery().await?;
        }
        let guard = self.discovery.read().await;
        let mut out = Vec::new();
        if let Some(d) = guard.as_ref() {
            for g in d.groups() {
                for v in g.versions() {
                    let gv = if g.name().is_empty() {
                        v.to_owned()
                    } else {
                        format!("{}/{v}", g.name())
                    };
                    for (res, _) in g.versioned_resources(v) {
                        out.push(format!("{gv}/{}", res.kind));
                    }
                    out.push(gv);
                }
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    /// Reads one key of a Secret's `data`. The value is never logged.
    pub async fn secret_data(
        &self,
        namespace: &str,
        name: &str,
        key: &str,
    ) -> Result<SecretSlice<u8>, KubeError> {
        let api: Api<Secret> = Api::namespaced(self.client.clone(), namespace);
        let target = format!("Secret {namespace}/{name}");
        let secret = api
            .get(name)
            .await
            .map_err(|e| KubeError::api("get", target, e))?;
        secret
            .data
            .and_then(|mut d| d.remove(key))
            .map(|v| SecretSlice::from(v.0))
            .ok_or_else(|| KubeError::SecretKey {
                namespace: namespace.to_owned(),
                name: name.to_owned(),
                key: key.to_owned(),
            })
    }

    /// `Ok(false)` when a delete/get error is a 404.
    pub(crate) fn not_found_ok<T>(
        res: Result<T, kube::Error>,
        op: &'static str,
        target: &ObjectRef,
    ) -> Result<Option<T>, KubeError> {
        match res {
            Ok(v) => Ok(Some(v)),
            Err(e) if is_not_found(&e) => Ok(None),
            Err(e) => Err(KubeError::api(op, target, e)),
        }
    }
}

fn gvk_api_version(gvk: &GroupVersionKind) -> String {
    if gvk.group.is_empty() {
        gvk.version.clone()
    } else {
        format!("{}/{}", gvk.group, gvk.version)
    }
}

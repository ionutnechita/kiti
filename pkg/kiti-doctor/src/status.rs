// SPDX-License-Identifier: Apache-2.0
//! `kiti status`: what exists right now. Read-only; every remote part has
//! a deadline and reports its error instead of failing the whole report.

use std::collections::BTreeSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use k8s_openapi::api::core::v1::{ConfigMap, Node as KubeNode};
use kiti_api::v1alpha1::{Cluster, Os, RegistryBackend};
use kiti_capi::status::{HostView, MachineView};
use kiti_config::LoadedKit;
use kiti_container::Runtime;
use kiti_core::Workspace;
use kiti_kube::{INVENTORY_LABEL, Inventory, KubeClient, MANAGED_BY_LABEL, MANAGED_BY_VALUE};
use kube::api::{Api, ListParams};
use serde::Serialize;
use serde_json::Value;

const CLUSTER_TIMEOUT: Duration = Duration::from_secs(10);
const SERVICES_TIMEOUT: Duration = Duration::from_secs(20);
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusReport {
    pub kit: String,
    pub day0: Day0Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os: Option<OsStatus>,
    pub cluster: ClusterStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capi: Option<CapiStatus>,
    /// `None` when the cluster is not reachable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub services: Option<ServicesStatus>,
    pub workflows: Vec<WorkflowStatus>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Day0Status {
    pub workspace: PathBuf,
    pub initialized: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registry: Option<RegistryStatus>,
    pub certificates: Vec<CertificateStatus>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryStatus {
    pub backend: String,
    /// `host:port` nodes pull from.
    pub address: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    /// Container state (`running (health: healthy)`, `exited`, `absent`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// TLS + credentials probe of `/v2/`; `None` when not probed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub healthy: Option<bool>,
    /// Bytes below the registry's data directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub storage_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CertificateStatus {
    pub name: String,
    /// RFC 3339.
    pub not_after: String,
    pub days_left: i64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OsStatus {
    pub provider: String,
    pub nodes: Vec<OsNodeStatus>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OsNodeStatus {
    pub name: String,
    pub provisioned: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClusterStatus {
    pub provider: String,
    /// The admin kubeconfig, when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kubeconfig: Option<PathBuf>,
    pub reachable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub nodes: Vec<NodeStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeStatus {
    pub name: String,
    pub ready: bool,
    pub roles: Vec<String>,
    pub version: String,
    /// Why it is not ready.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapiStatus {
    /// Whether the management cluster's kubeconfig exists.
    pub management: bool,
    pub hosts: Vec<HostView>,
    pub machines: Vec<MachineView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicesStatus {
    pub sets: Vec<SetStatus>,
    /// Selected by the kit but not deployed (`svc-<name>` / `ext-<name>`).
    pub missing: Vec<String>,
    /// Deployed but no longer selected.
    pub extra: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SetKind {
    Service,
    Extension,
}

/// One deployed apply set.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetStatus {
    /// Inventory name, `svc-<service>` or `ext-<extension>`.
    pub name: String,
    pub kind: SetKind,
    /// Chart version from the objects' `helm.sh/chart` label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Version the kit selects.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<String>,
    pub objects: usize,
    /// Every `Deployment`, `StatefulSet` and `DaemonSet` rolled out, and the
    /// first deploy went through to its end.
    pub ready: bool,
    pub pending: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStatus {
    pub name: String,
    /// Latest step finish, seconds since the Unix epoch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
    /// The last run finished and every recorded step is ok.
    pub ok: bool,
    /// The last run did not finish: interrupted, or still running.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unfinished: bool,
    pub steps: Vec<WorkflowStepStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStepStatus {
    pub name: String,
    pub plugin: String,
    pub ok: bool,
    pub finished_at: u64,
}

fn err_line(e: &(dyn std::error::Error + 'static)) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut cur = Some(e);
    while let Some(err) = cur {
        let s = err.to_string();
        if !parts.iter().any(|p| p.contains(&s)) {
            parts.push(s);
        }
        cur = err.source();
    }
    parts.join(": ").replace('\n', " ")
}

async fn within<T>(
    limit: Duration,
    f: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::time::timeout(limit, f)
        .await
        .unwrap_or_else(|_| Err(format!("no answer within {}s", limit.as_secs())))
}

/// Everything about the kit, gathered concurrently.
pub async fn status(l: &LoadedKit) -> StatusReport {
    let ws = Workspace::new(&l.base_dir);
    let capi = async {
        match &l.kit.spec.cluster {
            Cluster::Capi(_) => Some(capi_status(l).await),
            _ => None,
        }
    };
    let (day0, (cluster, services), capi) = tokio::join!(day0(l, &ws), cluster(l), capi);
    StatusReport {
        kit: l.kit.metadata.name.clone(),
        day0,
        os: os_status(l),
        cluster,
        capi,
        services,
        workflows: workflows(&ws),
    }
}

async fn day0(l: &LoadedKit, ws: &Workspace) -> Day0Status {
    let state = kiti_day0::Day0State::load(&ws.run_dir());
    let mut out = Day0Status {
        workspace: ws.root().to_owned(),
        initialized: matches!(state, Ok(Some(_))),
        registry: None,
        certificates: certificates(ws),
    };
    let backend = l.kit.spec.registry.backend;
    let mut reg = match state {
        Ok(Some(s)) => RegistryStatus {
            backend: backend_name(backend).into(),
            address: s.registry,
            ..RegistryStatus::default()
        },
        Ok(None) => return out,
        Err(e) => {
            out.registry = Some(RegistryStatus {
                backend: backend_name(backend).into(),
                error: Some(err_line(&e)),
                ..RegistryStatus::default()
            });
            return out;
        }
    };
    reg.storage_bytes = kiti_day0::registry_data_dir(ws, backend)
        .filter(|d| d.exists())
        .map(|d| dir_size(&d));
    match backend {
        RegistryBackend::Zot => {
            let name = kiti_day0::registry_container_name(ws);
            let pref = match l.kit.spec.host.container_runtime {
                kiti_api::v1alpha1::ContainerRuntime::Auto => {
                    kiti_container::RuntimePreference::Auto
                }
                kiti_api::v1alpha1::ContainerRuntime::Docker => {
                    kiti_container::RuntimePreference::Docker
                }
                kiti_api::v1alpha1::ContainerRuntime::Podman => {
                    kiti_container::RuntimePreference::Podman
                }
            };
            reg.state = Some(match Runtime::connect(pref).await {
                Ok(r) => match r.inspect_state(&name).await {
                    Ok(s) => s.to_string(),
                    Err(kiti_container::ContainerError::NotFound { .. }) => "absent".into(),
                    Err(e) => {
                        reg.error = Some(err_line(&e));
                        "unknown".into()
                    }
                },
                Err(e) => {
                    reg.error = Some(err_line(&e));
                    "unknown".into()
                }
            });
            reg.container = Some(name);
        }
        RegistryBackend::Harbor => {
            let h = kiti_day0::harbor_for(ws);
            reg.state = Some(match h.running().await {
                Ok(true) => "running".into(),
                Ok(false) => "stopped".into(),
                Err(e) => {
                    reg.error = Some(err_line(&e));
                    "unknown".into()
                }
            });
            reg.container = Some(h.project().to_owned());
        }
        RegistryBackend::External => {}
    }
    if backend != RegistryBackend::External
        && let Ok(Some(a)) = kiti_day0::existing_registry_access(l)
    {
        let opts = kiti_registry::ProbeOptions {
            timeout: PROBE_TIMEOUT,
            interval: Duration::from_millis(500),
        };
        let url = format!("https://{}", a.host);
        let ca = a.ca_pem.unwrap_or_default();
        reg.healthy = Some(
            kiti_registry::probe(&url, &ca, &a.credentials, &opts)
                .await
                .is_ok(),
        );
    }
    out.registry = Some(reg);
    out
}

fn backend_name(b: RegistryBackend) -> &'static str {
    match b {
        RegistryBackend::Zot => "zot",
        RegistryBackend::Harbor => "harbor",
        RegistryBackend::External => "external",
    }
}

/// Total size of the regular files below `dir` (unreadable parts skipped).
pub(crate) fn dir_size(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_owned()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.filter_map(Result::ok) {
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(t) if t.is_file() => total += e.metadata().map_or(0, |m| m.len()),
                _ => {}
            }
        }
    }
    total
}

fn certificates(ws: &Workspace) -> Vec<CertificateStatus> {
    let now = time::OffsetDateTime::now_utc();
    crate::doctor::certificate_files(ws)
        .into_iter()
        .filter_map(|(name, path)| {
            let pem = std::fs::read_to_string(path).ok()?;
            let info = kiti_pki::CertInfo::from_pem(&pem).ok()?;
            Some(CertificateStatus {
                name,
                not_after: info
                    .not_after
                    .format(&time::format_description::well_known::Rfc3339)
                    .unwrap_or_default(),
                days_left: (info.not_after - now).whole_days(),
            })
        })
        .collect()
}

fn os_status(l: &LoadedKit) -> Option<OsStatus> {
    let Some(Os::Pxe(_)) = &l.kit.spec.os else {
        return None;
    };
    let done = kiti_os::provisioned(l);
    Some(OsStatus {
        provider: "pxe".into(),
        nodes: l
            .kit
            .spec
            .nodes
            .iter()
            .map(|n| {
                let p = done.iter().find(|p| p.name == n.name);
                OsNodeStatus {
                    name: n.name.clone(),
                    provisioned: p.is_some(),
                    image: p.and_then(|p| p.image.clone()),
                }
            })
            .collect(),
    })
}

async fn cluster(l: &LoadedKit) -> (ClusterStatus, Option<ServicesStatus>) {
    // Built clusters: the workspace kubeconfig; `existing`: the kit's
    // reference, once `cluster build` recorded it.
    let access = kiti_service::ClusterAccess::for_kit(l);
    let mut out = ClusterStatus {
        provider: l.kit.spec.cluster.provider_name().into(),
        ..ClusterStatus::default()
    };
    if !access.is_available() {
        return (out, None);
    }
    out.kubeconfig = Some(PathBuf::from(access.describe()));
    let probed = within(CLUSTER_TIMEOUT, async {
        let client = access.client().await.map_err(|e| err_line(&e))?;
        let version = client
            .server_version()
            .await
            .map_err(|e| err_line(&e))?
            .git_version;
        let nodes = Api::<KubeNode>::all(client.client().clone())
            .list(&ListParams::default())
            .await
            .map_err(|e| err_line(&e))?;
        Ok((client, version, nodes.items))
    })
    .await;
    let client = match probed {
        Ok((client, version, nodes)) => {
            out.reachable = true;
            out.version = Some(version);
            out.nodes = nodes.iter().map(node_status).collect();
            out.nodes.sort_by(|a, b| a.name.cmp(&b.name));
            client
        }
        Err(e) => {
            out.error = Some(e);
            return (out, None);
        }
    };
    let services = match within(SERVICES_TIMEOUT, services(l, &client)).await {
        Ok(s) => s,
        Err(e) => ServicesStatus {
            error: Some(e),
            ..ServicesStatus::default()
        },
    };
    (out, Some(services))
}

pub(crate) fn node_status(n: &KubeNode) -> NodeStatus {
    let labels = n.metadata.labels.clone().unwrap_or_default();
    let mut roles: Vec<String> = labels
        .keys()
        .filter_map(|k| k.strip_prefix("node-role.kubernetes.io/"))
        .filter(|r| !r.is_empty())
        .map(str::to_owned)
        .collect();
    roles.sort();
    let status = n.status.as_ref();
    let ready = status
        .and_then(|s| s.conditions.as_ref())
        .and_then(|c| c.iter().find(|c| c.type_ == "Ready"));
    let is_ready = ready.is_some_and(|c| c.status == "True");
    NodeStatus {
        name: n.metadata.name.clone().unwrap_or_default(),
        ready: is_ready,
        roles,
        version: status
            .and_then(|s| s.node_info.as_ref())
            .map(|i| i.kubelet_version.clone())
            .unwrap_or_default(),
        reason: (!is_ready).then(|| {
            ready.map_or_else(
                || "no Ready condition".to_owned(),
                |c| {
                    let r = c.reason.clone().unwrap_or_default();
                    match c.message.as_deref().filter(|m| !m.is_empty()) {
                        Some(m) if !r.is_empty() => format!("{r}: {m}"),
                        Some(m) => m.to_owned(),
                        None if r.is_empty() => "not ready".to_owned(),
                        None => r,
                    }
                },
            )
        }),
    }
}

/// Chart version in a `helm.sh/chart` label (`<chart>-<version>`).
pub(crate) fn chart_version(label: &str) -> Option<&str> {
    let b = label.as_bytes();
    (1..b.len())
        .find(|&i| b[i - 1] == b'-' && b[i].is_ascii_digit())
        .map(|i| &label[i..])
}

/// What the kit wants: services and extension object sets, each with the
/// version it selects; and why the services could not be resolved.
fn expected_sets(l: &LoadedKit) -> (Vec<(String, Option<String>)>, Option<String>) {
    let mut expected: Vec<(String, Option<String>)> = Vec::new();
    let mut error = None;
    let services = kiti_service::selected(l).unwrap_or_else(|e| {
        error = Some(err_line(&e));
        Vec::new()
    });
    expected.extend(
        services
            .iter()
            .map(|s| (format!("svc-{}", s.name()), Some(s.entry.version.clone()))),
    );
    // kiti's cluster issuer comes with cert-manager.
    if expected.iter().any(|(n, _)| n == "svc-cert-manager") {
        expected.push((format!("ext-{}", kiti_service::ISSUER_SET), None));
    }
    // As on deploy: some sets exist only where their service is deployed.
    let namespace_of = |name: &str| {
        services
            .iter()
            .find(|s| s.name() == name)
            .map_or_else(String::new, |s| s.namespace.clone())
    };
    expected.extend(
        kiti_extensions::object_sets(&l.kit.spec.extensions, namespace_of)
            .iter()
            .map(|s| (format!("ext-{}", s.name), None)),
    );
    (expected, error)
}

async fn services(l: &LoadedKit, client: &KubeClient) -> Result<ServicesStatus, String> {
    let mut out = ServicesStatus::default();
    let (expected, error) = expected_sets(l);
    out.error = error;
    let records = Api::<ConfigMap>::namespaced(
        client.client().clone(),
        kiti_kube::DEFAULT_INVENTORY_NAMESPACE,
    )
    .list(&ListParams::default().labels(&format!(
        "{MANAGED_BY_LABEL}={MANAGED_BY_VALUE},{INVENTORY_LABEL}"
    )))
    .await
    .map_err(|e| err_line(&e))?;
    let mut deployed: BTreeSet<String> = records
        .items
        .iter()
        .filter_map(|cm| {
            // Members are labelled too, and may outlive their set's record.
            let name = cm.metadata.labels.as_ref()?.get(INVENTORY_LABEL)?;
            let record = Inventory::new(name).ok()?.record_name();
            (cm.metadata.name.as_ref() == Some(&record)).then(|| name.clone())
        })
        .filter(|n| n.starts_with("svc-") || n.starts_with("ext-"))
        .collect();
    for name in &deployed {
        let want = expected
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, v)| v.clone());
        out.sets.push(set_status(client, name, want).await?);
    }
    for (n, _) in &expected {
        if !deployed.remove(n) {
            out.missing.push(n.clone());
        }
    }
    out.extra = deployed
        .into_iter()
        .filter(|d| !expected.iter().any(|(n, _)| n == d))
        .collect();
    Ok(out)
}

async fn set_status(
    client: &KubeClient,
    name: &str,
    expected_version: Option<String>,
) -> Result<SetStatus, String> {
    let inv = Inventory::new(name).map_err(|e| err_line(&e))?;
    let record = client
        .inventory_record(&inv)
        .await
        .map_err(|e| err_line(&e))?;
    let incomplete = record.as_ref().is_some_and(|r| r.incomplete);
    let refs = record.map(|r| r.objects).unwrap_or_default();
    let workloads: Vec<_> = refs
        .iter()
        .filter(|r| matches!(r.kind.as_str(), "Deployment" | "StatefulSet" | "DaemonSet"))
        .collect();
    let probe: Vec<_> = if workloads.is_empty() {
        refs.iter().take(1).collect()
    } else {
        workloads.clone()
    };
    let fetched = futures::future::join_all(
        probe
            .iter()
            .map(|r| async move { (r, client.get(r).await) }),
    )
    .await;
    // Subcharts label their objects with their own version: the kit's
    // version wins when any object carries it.
    let mut versions = Vec::new();
    let mut pending = Vec::new();
    if incomplete {
        pending.push("its first deploy has not finished: run `kiti service deploy`".to_owned());
    }
    for (r, got) in fetched {
        let is_workload = workloads.contains(r);
        match got {
            Ok(Some(obj)) => {
                let v = serde_json::to_value(&obj).unwrap_or_default();
                if let Some(found) = v
                    .pointer("/metadata/labels/helm.sh~1chart")
                    .and_then(Value::as_str)
                    .and_then(chart_version)
                {
                    versions.push(found.to_owned());
                }
                if is_workload {
                    match kiti_kube::readiness(&v) {
                        kiti_kube::Readiness::Ready => {}
                        kiti_kube::Readiness::Pending(why) | kiti_kube::Readiness::Failed(why) => {
                            pending.push(format!("{r}: {why}"));
                        }
                    }
                }
            }
            Ok(None) if is_workload => pending.push(format!("{r}: missing")),
            Ok(None) => {}
            Err(e) => pending.push(format!("{r}: {}", err_line(&e))),
        }
    }
    let version = versions
        .iter()
        .find(|v| Some(*v) == expected_version.as_ref())
        .or(versions.first())
        .cloned();
    Ok(SetStatus {
        name: name.to_owned(),
        kind: if name.starts_with("ext-") {
            SetKind::Extension
        } else {
            SetKind::Service
        },
        version,
        expected_version,
        objects: refs.len(),
        ready: pending.is_empty(),
        pending,
    })
}

async fn capi_status(l: &LoadedKit) -> CapiStatus {
    let capi = match kiti_capi::Capi::for_kit(l) {
        Ok(c) => c,
        Err(e) => {
            return CapiStatus {
                error: Some(err_line(&e)),
                ..CapiStatus::default()
            };
        }
    };
    let observed = within(CLUSTER_TIMEOUT, async {
        capi.observe().await.map_err(|e| err_line(&e))
    })
    .await;
    match observed {
        Ok(Some(o)) => CapiStatus {
            management: true,
            hosts: o.hosts,
            machines: o.machines,
            error: None,
        },
        Ok(None) => CapiStatus::default(),
        Err(e) => CapiStatus {
            management: true,
            error: Some(e),
            ..CapiStatus::default()
        },
    }
}

fn workflows(ws: &Workspace) -> Vec<WorkflowStatus> {
    let Ok(dir) = std::fs::read_dir(ws.run_dir().join("workflows")) else {
        return Vec::new();
    };
    let mut out: Vec<WorkflowStatus> = dir
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .map(|p| workflow(&p))
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// The parts of a workflow state file (`.kiti/run/workflows/<name>.json`)
/// status shows.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct StateFile {
    workflow: String,
    #[serde(default)]
    unfinished: bool,
    steps: std::collections::BTreeMap<String, StepRecord>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct StepRecord {
    plugin: String,
    ok: bool,
    finished_at: u64,
}

pub(crate) fn workflow(path: &Path) -> WorkflowStatus {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let parsed = std::fs::read_to_string(path)
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str::<StateFile>(&t).map_err(|e| e.to_string()));
    match parsed {
        Ok(s) => {
            let steps: Vec<WorkflowStepStatus> = s
                .steps
                .iter()
                .map(|(name, r)| WorkflowStepStatus {
                    name: name.clone(),
                    plugin: r.plugin.clone(),
                    ok: r.ok,
                    finished_at: r.finished_at,
                })
                .collect();
            WorkflowStatus {
                name: s.workflow,
                finished_at: steps.iter().map(|s| s.finished_at).max(),
                ok: !s.unfinished && steps.iter().all(|s| s.ok),
                unfinished: s.unfinished,
                steps,
                error: None,
            }
        }
        Err(e) => WorkflowStatus {
            name: stem,
            finished_at: None,
            ok: false,
            unfinished: false,
            steps: Vec::new(),
            error: Some(e),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chart_versions() {
        assert_eq!(chart_version("metrics-server-3.14.0"), Some("3.14.0"));
        assert_eq!(
            chart_version("kube-prometheus-stack-65.1.0-rc1"),
            Some("65.1.0-rc1")
        );
        assert_eq!(chart_version("plain"), None);
    }

    #[test]
    fn kube_nodes() {
        let n: KubeNode = serde_json::from_value(serde_json::json!({
            "metadata": {"name": "cp", "labels": {
                "node-role.kubernetes.io/control-plane": "", "node-role.kubernetes.io/etcd": "true", "x": "y"}},
            "status": {"nodeInfo": {"kubeletVersion": "v1.34.1", "architecture": "amd64",
                "bootID": "", "containerRuntimeVersion": "", "kernelVersion": "", "kubeProxyVersion": "",
                "machineID": "", "operatingSystem": "linux", "osImage": "", "systemUUID": ""},
                "conditions": [{"type": "Ready", "status": "False", "reason": "KubeletNotReady", "message": "cni not ready"}]}
        }))
        .unwrap();
        let s = node_status(&n);
        assert_eq!(s.roles, ["control-plane", "etcd"]);
        assert_eq!(s.version, "v1.34.1");
        assert!(!s.ready);
        assert_eq!(s.reason.as_deref(), Some("KubeletNotReady: cni not ready"));
    }

    #[test]
    fn workflow_state_files() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("kind.json");
        std::fs::write(
            &p,
            r#"{"format":1,"workflow":"kind","steps":{
                "init":{"plugin":"day0.init","inputSha256":"a","ok":true,"finishedAt":10},
                "build":{"plugin":"cluster.build","inputSha256":"b","ok":false,"finishedAt":20}}}"#,
        )
        .unwrap();
        let w = workflow(&p);
        assert_eq!(
            (w.name.as_str(), w.ok, w.finished_at),
            ("kind", false, Some(20))
        );
        assert_eq!(w.steps.len(), 2);
        // A run that did not finish: what it recorded succeeded, it did not.
        std::fs::write(
            &p,
            r#"{"format":1,"workflow":"kind","unfinished":true,"steps":{
                "init":{"plugin":"day0.init","inputSha256":"a","ok":true,"finishedAt":10}}}"#,
        )
        .unwrap();
        assert!(!workflow(&p).ok);
        std::fs::write(&p, "{").unwrap();
        let bad = workflow(&p);
        assert!(bad.error.is_some() && bad.name == "kind");
    }

    #[test]
    fn sizes() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("a/b")).unwrap();
        std::fs::write(d.path().join("a/b/f"), [0u8; 100]).unwrap();
        std::fs::write(d.path().join("g"), [0u8; 23]).unwrap();
        assert_eq!(dir_size(d.path()), 123);
    }

    #[test]
    fn node_feature_discovery_set_is_expected() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("kit.yaml");
        std::fs::write(
            &p,
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: t}\nspec:\n  cluster: {provider: kind}\n  extensions: {nodeFeatureDiscovery: {}}\n",
        )
        .unwrap();
        let l = kiti_config::Loader::new().load(&p).unwrap();
        let (expected, error) = expected_sets(&l);
        assert_eq!(error, None);
        assert!(expected.iter().any(|(n, _)| n == "ext-nfd"), "{expected:?}");
    }

    #[tokio::test]
    async fn empty_workspace() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("kit.yaml");
        std::fs::write(
            &p,
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: t}\nspec:\n  cluster: {provider: kind}\n",
        )
        .unwrap();
        let l = kiti_config::Loader::new().load(&p).unwrap();
        let r = Box::pin(status(&l)).await;
        assert!(!r.day0.initialized);
        assert!(r.day0.registry.is_none());
        assert_eq!(r.cluster.provider, "kind");
        assert!(r.cluster.kubeconfig.is_none() && !r.cluster.reachable);
        assert!(r.services.is_none() && r.os.is_none() && r.capi.is_none());
        assert!(r.workflows.is_empty());
        assert!(!d.path().join(".kiti").exists());
    }
}

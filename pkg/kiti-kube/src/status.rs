// SPDX-License-Identifier: Apache-2.0
//! Pure readiness checks on full object JSON (as returned by the API server).
//!
//! The rollout rules follow `kubectl rollout status`.

use std::fmt::Write as _;

use serde_json::Value;

/// Readiness of one object at one point in time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Readiness {
    /// The object reached the desired state.
    Ready,
    /// Not yet; the string says why.
    Pending(String),
    /// The object can no longer become ready (Job failed, rollout deadline exceeded, …).
    Failed(String),
}

/// What to wait for on an object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitFor {
    /// Kind-specific readiness (see [`readiness`]).
    Ready,
    /// `status.conditions[type=<type>].status == <status>` (like `kubectl wait --for=condition=`).
    Condition {
        /// Condition type, e.g. `Available`.
        type_: String,
        /// Expected status, usually `True`.
        status: String,
    },
}

impl WaitFor {
    /// `condition=<type>` with status `True`.
    pub fn condition(type_: impl Into<String>) -> Self {
        Self::Condition {
            type_: type_.into(),
            status: "True".into(),
        }
    }

    pub(crate) fn evaluate(&self, obj: &Value) -> Readiness {
        match self {
            Self::Ready => readiness(obj),
            Self::Condition { type_, status } => condition_is(obj, type_, status),
        }
    }
}

/// Kind-specific readiness of a full object.
///
/// - `Deployment`, `StatefulSet`, `DaemonSet`: rollout complete.
/// - `Job`: `Complete` (or `Failed`, which is terminal).
/// - `CustomResourceDefinition`: `Established`.
/// - `Node`, `Pod`: `Ready` (a `Succeeded` pod counts as ready, `Failed` is terminal).
/// - `Namespace`: phase `Active`. `PersistentVolumeClaim`: phase `Bound`.
/// - `APIService`: `Available`.
/// - Rook `CephCluster`, `CephBlockPool`, `CephFilesystem`: phase `Ready`.
/// - `MutatingWebhookConfiguration`, `ValidatingWebhookConfiguration`
///   annotated for cert-manager's CA injection (`cert-manager.io/inject-ca-from*`):
///   every webhook has its `caBundle` (until then the API server cannot call them).
/// - anything else: ready as soon as it exists.
pub fn readiness(obj: &Value) -> Readiness {
    let kind = obj["kind"].as_str().unwrap_or_default();
    match kind {
        "Deployment" => deployment(obj),
        "StatefulSet" => statefulset(obj),
        "DaemonSet" => daemonset(obj),
        "Job" => job(obj),
        "CustomResourceDefinition" => crd(obj),
        "Node" => condition_is(obj, "Ready", "True"),
        "Pod" => pod(obj),
        "Namespace" => phase_is(obj, "Active"),
        "PersistentVolumeClaim" => phase_is(obj, "Bound"),
        "APIService" => condition_is(obj, "Available", "True"),
        // cert-manager: issued certificates and usable issuers.
        "Certificate" | "ClusterIssuer" | "Issuer"
            if obj["apiVersion"]
                .as_str()
                .is_some_and(|v| v.starts_with("cert-manager.io/")) =>
        {
            condition_is(obj, "Ready", "True")
        }
        // Rook: a Ceph cluster with its mons, mgr and OSDs; usable pools
        // and filesystems (MDS running).
        "CephCluster" | "CephBlockPool" | "CephFilesystem"
            if obj["apiVersion"]
                .as_str()
                .is_some_and(|v| v.starts_with("ceph.rook.io/")) =>
        {
            phase_is(obj, "Ready")
        }
        "MutatingWebhookConfiguration" | "ValidatingWebhookConfiguration" => webhooks(obj),
        _ => Readiness::Ready,
    }
}

/// Whether an object that runs to an end has done so: a `Pod` once it
/// `Succeeded` ([`readiness`] is content with a running one); any other kind
/// as for [`readiness`] (a `Job` once `Complete`).
pub fn completion(obj: &Value) -> Readiness {
    if obj["kind"].as_str() != Some("Pod") {
        return readiness(obj);
    }
    pod_ended(obj).unwrap_or_else(|| {
        let phase = obj["status"]["phase"].as_str().unwrap_or("unknown");
        Readiness::Pending(format!("phase {phase}{}", waiting_containers(obj)))
    })
}

fn webhooks(obj: &Value) -> Readiness {
    let injected = obj["metadata"]["annotations"].as_object().is_some_and(|a| {
        a.keys()
            .any(|k| k.starts_with("cert-manager.io/inject-ca-from"))
    });
    let missing = obj["webhooks"].as_array().into_iter().flatten().find(|w| {
        w["clientConfig"]["caBundle"]
            .as_str()
            .is_none_or(str::is_empty)
    });
    match missing {
        Some(w) if injected => Readiness::Pending(format!(
            "waiting for cert-manager to inject the CA of webhook {}",
            w["name"].as_str().unwrap_or("?")
        )),
        _ => Readiness::Ready,
    }
}

fn int(v: &Value) -> Option<i64> {
    v.as_i64()
}

fn condition<'a>(obj: &'a Value, type_: &str) -> Option<&'a Value> {
    obj["status"]["conditions"]
        .as_array()?
        .iter()
        .find(|c| c["type"].as_str() == Some(type_))
}

fn describe_condition(c: &Value) -> String {
    let mut s = format!(
        "{}={}",
        c["type"].as_str().unwrap_or("?"),
        c["status"].as_str().unwrap_or("?")
    );
    if let Some(r) = c["reason"].as_str().filter(|r| !r.is_empty()) {
        let _ = write!(s, " ({r})");
    }
    if let Some(m) = c["message"].as_str().filter(|m| !m.is_empty()) {
        let _ = write!(s, ": {m}");
    }
    s
}

/// `status.conditions[type].status == status`.
pub(crate) fn condition_is(obj: &Value, type_: &str, status: &str) -> Readiness {
    match condition(obj, type_) {
        Some(c) if c["status"].as_str() == Some(status) => Readiness::Ready,
        Some(c) => Readiness::Pending(describe_condition(c)),
        None => Readiness::Pending(format!("condition {type_} not reported yet")),
    }
}

fn phase_is(obj: &Value, want: &str) -> Readiness {
    match obj["status"]["phase"].as_str() {
        Some(p) if p == want => Readiness::Ready,
        Some(p) => Readiness::Pending(format!("phase {p}")),
        None => Readiness::Pending("no phase reported yet".into()),
    }
}

fn generation_observed(obj: &Value) -> Option<Readiness> {
    let generation = int(&obj["metadata"]["generation"]).unwrap_or(0);
    let observed = int(&obj["status"]["observedGeneration"]).unwrap_or(0);
    (generation > observed).then(|| {
        Readiness::Pending(format!(
            "waiting for the controller to observe generation {generation} (observed {observed})"
        ))
    })
}

fn deployment(obj: &Value) -> Readiness {
    if let Some(r) = generation_observed(obj) {
        return r;
    }
    if let Some(c) = condition(obj, "Progressing")
        && c["reason"].as_str() == Some("ProgressDeadlineExceeded")
    {
        return Readiness::Failed(format!(
            "rollout exceeded its progress deadline: {}",
            describe_condition(c)
        ));
    }
    let status = &obj["status"];
    let desired = int(&obj["spec"]["replicas"]).unwrap_or(1);
    let updated = int(&status["updatedReplicas"]).unwrap_or(0);
    let replicas = int(&status["replicas"]).unwrap_or(0);
    let available = int(&status["availableReplicas"]).unwrap_or(0);
    if updated < desired {
        return Readiness::Pending(format!(
            "{updated} of {desired} replicas updated{}",
            unavailable_hint(obj)
        ));
    }
    if replicas > updated {
        return Readiness::Pending(format!(
            "{} old replicas pending termination",
            replicas - updated
        ));
    }
    if available < updated {
        return Readiness::Pending(format!(
            "{available} of {updated} updated replicas available{}",
            unavailable_hint(obj)
        ));
    }
    Readiness::Ready
}

fn unavailable_hint(obj: &Value) -> String {
    condition(obj, "Available")
        .filter(|c| c["status"].as_str() != Some("True"))
        .map(|c| format!("; {}", describe_condition(c)))
        .unwrap_or_default()
}

fn update_strategy(obj: &Value) -> &str {
    obj["spec"]["updateStrategy"]["type"]
        .as_str()
        .unwrap_or("RollingUpdate")
}

fn statefulset(obj: &Value) -> Readiness {
    if update_strategy(obj) == "OnDelete" {
        // Rollout is driven by manual pod deletion; nothing to wait for.
        return Readiness::Ready;
    }
    if let Some(r) = generation_observed(obj) {
        return r;
    }
    let status = &obj["status"];
    let desired = int(&obj["spec"]["replicas"]).unwrap_or(1);
    let ready = int(&status["readyReplicas"]).unwrap_or(0);
    if ready < desired {
        return Readiness::Pending(format!("{ready} of {desired} replicas ready"));
    }
    if let Some(partition) =
        int(&obj["spec"]["updateStrategy"]["rollingUpdate"]["partition"]).filter(|p| *p > 0)
    {
        let updated = int(&status["updatedReplicas"]).unwrap_or(0);
        let want = desired - partition;
        if updated < want {
            return Readiness::Pending(format!(
                "partitioned rollout: {updated} of {want} replicas updated"
            ));
        }
        return Readiness::Ready;
    }
    let update_rev = status["updateRevision"].as_str();
    let current_rev = status["currentRevision"].as_str();
    if update_rev != current_rev {
        let updated = int(&status["updatedReplicas"]).unwrap_or(0);
        return Readiness::Pending(format!(
            "rolling update in progress: {updated} of {desired} pods at revision {}",
            update_rev.unwrap_or("?")
        ));
    }
    Readiness::Ready
}

fn daemonset(obj: &Value) -> Readiness {
    if update_strategy(obj) == "OnDelete" {
        return Readiness::Ready;
    }
    if let Some(r) = generation_observed(obj) {
        return r;
    }
    let status = &obj["status"];
    let desired = int(&status["desiredNumberScheduled"]).unwrap_or(0);
    let updated = int(&status["updatedNumberScheduled"]).unwrap_or(0);
    let available = int(&status["numberAvailable"]).unwrap_or(0);
    if updated < desired {
        return Readiness::Pending(format!("{updated} of {desired} pods updated"));
    }
    if available < desired {
        return Readiness::Pending(format!("{available} of {desired} updated pods available"));
    }
    Readiness::Ready
}

fn job(obj: &Value) -> Readiness {
    if let Some(c) = condition(obj, "Failed")
        && c["status"].as_str() == Some("True")
    {
        return Readiness::Failed(describe_condition(c));
    }
    if condition(obj, "Complete").is_some_and(|c| c["status"].as_str() == Some("True")) {
        return Readiness::Ready;
    }
    let status = &obj["status"];
    Readiness::Pending(format!(
        "active {}, succeeded {}, failed {}",
        int(&status["active"]).unwrap_or(0),
        int(&status["succeeded"]).unwrap_or(0),
        int(&status["failed"]).unwrap_or(0)
    ))
}

fn crd(obj: &Value) -> Readiness {
    if let Some(c) = condition(obj, "NamesAccepted")
        && c["status"].as_str() == Some("False")
    {
        return Readiness::Failed(describe_condition(c));
    }
    condition_is(obj, "Established", "True")
}

/// The state of a pod that ran to its end.
fn pod_ended(obj: &Value) -> Option<Readiness> {
    match obj["status"]["phase"].as_str() {
        Some("Succeeded") => Some(Readiness::Ready),
        Some("Failed") => Some(Readiness::Failed(format!(
            "pod failed: {}",
            obj["status"]["message"].as_str().unwrap_or("no message")
        ))),
        _ => None,
    }
}

/// `; waiting containers: …`, empty when none waits.
fn waiting_containers(obj: &Value) -> String {
    let waiting: Vec<String> = obj["status"]["containerStatuses"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|cs| {
            let w = &cs["state"]["waiting"];
            w["reason"]
                .as_str()
                .map(|r| format!("{}: {r}", cs["name"].as_str().unwrap_or("?")))
        })
        .collect();
    if waiting.is_empty() {
        String::new()
    } else {
        format!("; waiting containers: {}", waiting.join(", "))
    }
}

fn pod(obj: &Value) -> Readiness {
    pod_ended(obj).unwrap_or_else(|| match condition_is(obj, "Ready", "True") {
        Readiness::Pending(reason) => {
            Readiness::Pending(format!("{reason}{}", waiting_containers(obj)))
        }
        other => other,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn deploy(generation: i64, spec_replicas: i64, status: &Value) -> Value {
        json!({
            "apiVersion": "apps/v1", "kind": "Deployment",
            "metadata": {"name": "web", "generation": generation},
            "spec": {"replicas": spec_replicas},
            "status": status,
        })
    }

    fn pending(r: &Readiness) -> &str {
        match r {
            Readiness::Pending(s) => s,
            other => panic!("expected pending, got {other:?}"),
        }
    }

    #[test]
    fn deployment_rollout() {
        let d = deploy(2, 3, &json!({"observedGeneration": 1}));
        assert!(pending(&readiness(&d)).contains("observe generation 2"));

        let d = deploy(
            2,
            3,
            &json!({"observedGeneration": 2, "updatedReplicas": 1, "replicas": 3,
                "conditions": [{"type": "Available", "status": "False",
                    "reason": "MinimumReplicasUnavailable", "message": "not enough"}]}),
        );
        let msg = readiness(&d);
        assert!(pending(&msg).starts_with("1 of 3 replicas updated"));
        assert!(pending(&msg).contains("MinimumReplicasUnavailable"));

        let d = deploy(
            2,
            3,
            &json!({"observedGeneration": 2, "updatedReplicas": 3, "replicas": 4}),
        );
        assert_eq!(
            pending(&readiness(&d)),
            "1 old replicas pending termination"
        );

        let d = deploy(
            2,
            3,
            &json!({"observedGeneration": 2, "updatedReplicas": 3, "replicas": 3,
                "availableReplicas": 2}),
        );
        assert_eq!(pending(&readiness(&d)), "2 of 3 updated replicas available");

        let d = deploy(
            2,
            3,
            &json!({"observedGeneration": 2, "updatedReplicas": 3, "replicas": 3,
                "availableReplicas": 3}),
        );
        assert_eq!(readiness(&d), Readiness::Ready);
    }

    #[test]
    fn deployment_defaults_and_deadline() {
        // spec.replicas defaults to 1.
        let d = json!({"kind": "Deployment", "metadata": {"generation": 1},
            "spec": {}, "status": {"observedGeneration": 1, "updatedReplicas": 1,
            "replicas": 1, "availableReplicas": 1}});
        assert_eq!(readiness(&d), Readiness::Ready);
        // Scaled to zero is ready.
        let d = deploy(1, 0, &json!({"observedGeneration": 1}));
        assert_eq!(readiness(&d), Readiness::Ready);

        let d = deploy(
            1,
            1,
            &json!({"observedGeneration": 1, "conditions": [{"type": "Progressing",
                "status": "False", "reason": "ProgressDeadlineExceeded"}]}),
        );
        assert!(matches!(readiness(&d), Readiness::Failed(m) if m.contains("deadline")));
    }

    #[test]
    fn statefulset_rollout() {
        let sts = |spec: &Value, status: &Value| {
            json!({"kind": "StatefulSet", "metadata": {"generation": 1},
                "spec": spec, "status": status})
        };
        let s = sts(
            &json!({"replicas": 2}),
            &json!({"observedGeneration": 1, "readyReplicas": 1}),
        );
        assert_eq!(pending(&readiness(&s)), "1 of 2 replicas ready");

        let s = sts(
            &json!({"replicas": 2}),
            &json!({"observedGeneration": 1, "readyReplicas": 2, "updatedReplicas": 1,
                "currentRevision": "a", "updateRevision": "b"}),
        );
        assert!(pending(&readiness(&s)).contains("revision b"));

        let s = sts(
            &json!({"replicas": 2}),
            &json!({"observedGeneration": 1, "readyReplicas": 2,
                "currentRevision": "b", "updateRevision": "b"}),
        );
        assert_eq!(readiness(&s), Readiness::Ready);

        let part = json!({"replicas": 3, "updateStrategy":
            {"type": "RollingUpdate", "rollingUpdate": {"partition": 2}}});
        let s = sts(
            &part,
            &json!({"observedGeneration": 1, "readyReplicas": 3, "updatedReplicas": 0,
                "currentRevision": "a", "updateRevision": "b"}),
        );
        assert!(pending(&readiness(&s)).contains("0 of 1"));
        let s = sts(
            &part,
            &json!({"observedGeneration": 1, "readyReplicas": 3, "updatedReplicas": 1,
                "currentRevision": "a", "updateRevision": "b"}),
        );
        assert_eq!(readiness(&s), Readiness::Ready);

        let s = sts(&json!({"updateStrategy": {"type": "OnDelete"}}), &json!({}));
        assert_eq!(readiness(&s), Readiness::Ready);
    }

    #[test]
    fn daemonset_rollout() {
        let ds = |gen_: i64, status: &Value| {
            json!({"kind": "DaemonSet", "metadata": {"generation": gen_}, "spec": {},
                "status": status})
        };
        assert!(pending(&readiness(&ds(2, &json!({"observedGeneration": 1})))).contains("observe"));
        let s = json!({"observedGeneration": 1, "desiredNumberScheduled": 3,
            "updatedNumberScheduled": 2, "numberAvailable": 2});
        assert_eq!(pending(&readiness(&ds(1, &s))), "2 of 3 pods updated");
        let s = json!({"observedGeneration": 1, "desiredNumberScheduled": 3,
            "updatedNumberScheduled": 3, "numberAvailable": 2});
        assert_eq!(
            pending(&readiness(&ds(1, &s))),
            "2 of 3 updated pods available"
        );
        let s = json!({"observedGeneration": 1, "desiredNumberScheduled": 3,
            "updatedNumberScheduled": 3, "numberAvailable": 3});
        assert_eq!(readiness(&ds(1, &s)), Readiness::Ready);
    }

    #[test]
    fn job_states() {
        let j = |status: &Value| json!({"kind": "Job", "status": status});
        assert_eq!(
            pending(&readiness(&j(&json!({"active": 1})))),
            "active 1, succeeded 0, failed 0"
        );
        let done = j(&json!({"conditions": [{"type": "Complete", "status": "True"}]}));
        assert_eq!(readiness(&done), Readiness::Ready);
        let failed = j(&json!({"conditions": [{"type": "Failed", "status": "True",
            "reason": "BackoffLimitExceeded", "message": "Job has reached the specified backoff limit"}]}));
        assert!(
            matches!(readiness(&failed), Readiness::Failed(m) if m.contains("BackoffLimitExceeded"))
        );
    }

    #[test]
    fn crd_node_pod_namespace() {
        let crd = json!({"kind": "CustomResourceDefinition", "status": {"conditions": [
            {"type": "NamesAccepted", "status": "True"},
            {"type": "Established", "status": "True"}]}});
        assert_eq!(readiness(&crd), Readiness::Ready);
        let crd = json!({"kind": "CustomResourceDefinition", "status": {"conditions": [
            {"type": "NamesAccepted", "status": "False", "reason": "MultipleNamesNotAllowed"}]}});
        assert!(matches!(readiness(&crd), Readiness::Failed(_)));
        let crd = json!({"kind": "CustomResourceDefinition", "status": {}});
        assert!(pending(&readiness(&crd)).contains("Established"));

        let node = json!({"kind": "Node", "status": {"conditions": [
            {"type": "Ready", "status": "False", "reason": "KubeletNotReady",
             "message": "container runtime network not ready"}]}});
        assert_eq!(
            pending(&readiness(&node)),
            "Ready=False (KubeletNotReady): container runtime network not ready"
        );

        let pod = json!({"kind": "Pod", "status": {"phase": "Pending",
            "conditions": [{"type": "Ready", "status": "False"}],
            "containerStatuses": [{"name": "app", "state": {"waiting": {"reason": "ImagePullBackOff"}}}]}});
        assert!(pending(&readiness(&pod)).contains("app: ImagePullBackOff"));
        let pod = json!({"kind": "Pod", "status": {"phase": "Succeeded"}});
        assert_eq!(readiness(&pod), Readiness::Ready);

        let pod = json!({"kind": "Pod", "status": {"phase": "Running",
            "conditions": [{"type": "Ready", "status": "True"}]}});
        assert_eq!(readiness(&pod), Readiness::Ready);
        assert_eq!(pending(&completion(&pod)), "phase Running");

        let ns = json!({"kind": "Namespace", "status": {"phase": "Terminating"}});
        assert_eq!(pending(&readiness(&ns)), "phase Terminating");
        assert_eq!(readiness(&json!({"kind": "ConfigMap"})), Readiness::Ready);
    }

    #[test]
    fn rook_ceph_phases() {
        let c = |phase: &str| {
            json!({"apiVersion": "ceph.rook.io/v1", "kind": "CephCluster",
                   "status": {"phase": phase}})
        };
        assert_eq!(pending(&readiness(&c("Progressing"))), "phase Progressing");
        assert_eq!(readiness(&c("Ready")), Readiness::Ready);
        let fs = json!({"apiVersion": "ceph.rook.io/v1", "kind": "CephFilesystem",
                        "status": {"phase": "Progressing"}});
        assert_eq!(pending(&readiness(&fs)), "phase Progressing");
        let other = json!({"apiVersion": "example.com/v1", "kind": "CephCluster"});
        assert_eq!(readiness(&other), Readiness::Ready);
    }

    #[test]
    fn generic_condition() {
        let obj = json!({"kind": "Widget", "status": {"conditions": [
            {"type": "Synced", "status": "True"}, {"type": "Healthy", "status": "False"}]}});
        assert_eq!(
            WaitFor::condition("Synced").evaluate(&obj),
            Readiness::Ready
        );
        assert!(matches!(
            WaitFor::condition("Healthy").evaluate(&obj),
            Readiness::Pending(_)
        ));
        let want_false = WaitFor::Condition {
            type_: "Healthy".into(),
            status: "False".into(),
        };
        assert_eq!(want_false.evaluate(&obj), Readiness::Ready);
        assert!(pending(&WaitFor::condition("Missing").evaluate(&obj)).contains("not reported"));
    }

    #[test]
    fn webhooks_wait_for_cert_manager_ca_injection() {
        let hook = |annotations: Value, ca: &str| {
            json!({
                "apiVersion": "admissionregistration.k8s.io/v1",
                "kind": "MutatingWebhookConfiguration",
                "metadata": {"name": "w", "annotations": annotations},
                "webhooks": [{"name": "a.example.com", "clientConfig": {"caBundle": ca}}],
            })
        };
        let inject = json!({"cert-manager.io/inject-ca-from": "ns/cert"});
        assert!(pending(&readiness(&hook(inject.clone(), ""))).contains("a.example.com"));
        assert_eq!(readiness(&hook(inject, "Y2E=")), Readiness::Ready);
        // Without the annotation nothing will inject it: no wait.
        assert_eq!(readiness(&hook(json!({}), "")), Readiness::Ready);
    }
}

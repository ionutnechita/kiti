// SPDX-License-Identifier: Apache-2.0
//! Polling waits with a timeout and cancellation.

use std::{future::Future, time::Duration};

use k8s_openapi::api::core::v1::Node;
use kube::{Api, api::ListParams};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::{
    KubeClient, KubeError, NotReady, ObjectRef,
    status::{Readiness, WaitFor, readiness},
};

/// Timeout, poll interval and optional cancellation for a wait.
#[derive(Debug, Clone)]
pub struct WaitOptions {
    /// Give up after this long.
    pub timeout: Duration,
    /// Delay between polls.
    pub poll_interval: Duration,
    /// Cancels the wait with [`KubeError::Cancelled`].
    pub cancel: Option<CancellationToken>,
}

impl Default for WaitOptions {
    /// Five minutes, polling every two seconds, not cancellable.
    fn default() -> Self {
        Self {
            timeout: Duration::from_mins(5),
            poll_interval: Duration::from_secs(2),
            cancel: None,
        }
    }
}

impl WaitOptions {
    /// Default options with `timeout`.
    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            timeout,
            ..Self::default()
        }
    }

    /// Adds a cancellation token.
    #[must_use]
    pub fn cancel_on(mut self, token: CancellationToken) -> Self {
        self.cancel = Some(token);
        self
    }
}

/// Polls `check` until it reports nothing pending, the timeout elapses, or
/// the wait is cancelled. `check` returns the objects still pending, or an
/// error for terminal failures.
pub(crate) async fn poll<F, Fut>(
    opts: &WaitOptions,
    what: &str,
    mut check: F,
) -> Result<(), KubeError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Vec<NotReady>, KubeError>>,
{
    let deadline = Instant::now() + opts.timeout;
    let cancel = opts.cancel.clone().unwrap_or_default();
    let mut pending = vec![NotReady {
        object: what.to_owned(),
        reason: "not checked yet".into(),
    }];
    loop {
        let round = tokio::select! {
            () = cancel.cancelled() => return Err(KubeError::Cancelled { what: what.to_owned() }),
            r = tokio::time::timeout_at(deadline, check()) => r,
        };
        match round {
            Ok(Ok(now)) if now.is_empty() => return Ok(()),
            Ok(Ok(now)) => pending = now,
            Ok(Err(e)) => return Err(e),
            Err(_elapsed) => break,
        }
        let next = (Instant::now() + opts.poll_interval).min(deadline);
        tokio::select! {
            () = cancel.cancelled() => return Err(KubeError::Cancelled { what: what.to_owned() }),
            () = tokio::time::sleep_until(next) => {}
        }
        if Instant::now() >= deadline {
            break;
        }
    }
    Err(KubeError::WaitTimeout {
        what: what.to_owned(),
        timeout: opts.timeout,
        pending,
    })
}

fn describe_targets(targets: &[(ObjectRef, WaitFor)]) -> String {
    match targets {
        [(one, _)] => one.to_string(),
        many => format!("{} objects", many.len()),
    }
}

impl KubeClient {
    /// Waits until every target satisfies its [`WaitFor`]. Missing objects
    /// and transient API errors count as "not ready yet"; terminal failures
    /// (a failed Job, a rollout past its deadline) end the wait early with
    /// [`KubeError::WaitFailed`].
    pub async fn wait_for(
        &self,
        targets: &[(ObjectRef, WaitFor)],
        opts: &WaitOptions,
    ) -> Result<(), KubeError> {
        let what = describe_targets(targets);
        let done = std::sync::Mutex::new(vec![false; targets.len()]);
        let done = &done;
        poll(opts, &what, || {
            let open: Vec<usize> = {
                let done = done
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                (0..targets.len()).filter(|i| !done[*i]).collect()
            };
            let checks = open.iter().map(|&i| {
                let (r, want) = &targets[i];
                async move {
                    let state = match self.get(r).await {
                        Ok(Some(obj)) => match serde_json::to_value(&obj) {
                            Ok(v) => want.evaluate(&v),
                            Err(e) => Readiness::Pending(format!("unreadable object: {e}")),
                        },
                        Ok(None) => Readiness::Pending("not found".into()),
                        Err(e) => Readiness::Pending(format!("API error: {e}")),
                    };
                    (i, state)
                }
            });
            let results = futures::future::join_all(checks);
            async move {
                let results = results.await;
                let mut pending = Vec::new();
                for (i, state) in results {
                    let object = targets[i].0.to_string();
                    match state {
                        Readiness::Ready => {
                            done.lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)[i] = true;
                        }
                        Readiness::Pending(reason) => pending.push(NotReady { object, reason }),
                        Readiness::Failed(reason) => {
                            return Err(KubeError::WaitFailed { object, reason });
                        }
                    }
                }
                Ok(pending)
            }
        })
        .await
    }

    /// Waits for kind-specific readiness of every object (see [`crate::readiness`]):
    /// rollouts, Jobs, CRDs, Nodes, Pods, Namespaces, …
    pub async fn wait_ready(
        &self,
        objects: &[ObjectRef],
        opts: &WaitOptions,
    ) -> Result<(), KubeError> {
        let targets: Vec<_> = objects
            .iter()
            .map(|r| (r.clone(), WaitFor::Ready))
            .collect();
        self.wait_for(&targets, opts).await
    }

    /// Waits for `status.conditions[type=condition_type]` to be `True`.
    pub async fn wait_condition(
        &self,
        object: &ObjectRef,
        condition_type: &str,
        opts: &WaitOptions,
    ) -> Result<(), KubeError> {
        self.wait_for(
            &[(object.clone(), WaitFor::condition(condition_type))],
            opts,
        )
        .await
    }

    /// Waits for the named CRDs to be `Established`.
    pub async fn wait_crds_established(
        &self,
        names: &[&str],
        opts: &WaitOptions,
    ) -> Result<(), KubeError> {
        let refs: Vec<_> = names
            .iter()
            .map(|n| {
                ObjectRef::new(
                    "apiextensions.k8s.io/v1",
                    "CustomResourceDefinition",
                    None,
                    n,
                )
            })
            .collect();
        self.wait_ready(&refs, opts).await
    }

    /// Waits until at least one Node exists and all Nodes are `Ready`.
    pub async fn wait_nodes_ready(&self, opts: &WaitOptions) -> Result<(), KubeError> {
        let api: Api<Node> = Api::all(self.client().clone());
        poll(opts, "all nodes Ready", || {
            let api = api.clone();
            async move {
                let nodes = match api.list(&ListParams::default()).await {
                    Ok(l) => l.items,
                    Err(e) => {
                        return Ok(vec![NotReady {
                            object: "nodes".into(),
                            reason: format!("API error: {e}"),
                        }]);
                    }
                };
                if nodes.is_empty() {
                    return Ok(vec![NotReady {
                        object: "nodes".into(),
                        reason: "no nodes registered".into(),
                    }]);
                }
                let mut pending = Vec::new();
                for node in nodes {
                    let name = node.metadata.name.clone().unwrap_or_default();
                    let mut value = serde_json::to_value(&node).unwrap_or_default();
                    value["kind"] = "Node".into();
                    if let Readiness::Pending(reason) | Readiness::Failed(reason) =
                        readiness(&value)
                    {
                        pending.push(NotReady {
                            object: format!("v1 Node {name}"),
                            reason,
                        });
                    }
                }
                Ok(pending)
            }
        })
        .await
    }

    /// Waits until none of the objects exists any more.
    pub async fn wait_deleted(
        &self,
        objects: &[ObjectRef],
        opts: &WaitOptions,
    ) -> Result<(), KubeError> {
        let what = match objects {
            [one] => format!("deletion of {one}"),
            many => format!("deletion of {} objects", many.len()),
        };
        poll(opts, &what, || async {
            let states = futures::future::join_all(objects.iter().map(|r| self.get(r))).await;
            let mut pending = Vec::new();
            for (r, state) in objects.iter().zip(states) {
                let reason = match state {
                    Ok(None) => continue,
                    Ok(Some(obj)) => deletion_reason(&obj),
                    Err(e) => format!("API error: {e}"),
                };
                pending.push(NotReady {
                    object: r.to_string(),
                    reason,
                });
            }
            Ok(pending)
        })
        .await
    }
}

fn deletion_reason(obj: &kube::api::DynamicObject) -> String {
    let finalizers = obj.metadata.finalizers.as_deref().unwrap_or_default();
    let mut reason = match (&obj.metadata.deletion_timestamp, finalizers) {
        (None, _) => return "still exists (no deletion requested)".into(),
        (Some(_), []) => "terminating".to_owned(),
        (Some(_), f) => format!("terminating, finalizers: {}", f.join(", ")),
    };
    // A Namespace says in its conditions what holds it back.
    if obj.types.as_ref().is_some_and(|t| t.kind == "Namespace") {
        let conditions = obj.data["status"]["conditions"].as_array();
        for c in conditions.into_iter().flatten() {
            if c["status"] == "True"
                && let Some(message) = c["message"].as_str()
            {
                reason.push_str("; ");
                reason.extend(message.chars().take(200));
                if message.chars().count() > 200 {
                    reason.push_str("...");
                }
            }
        }
    }
    reason
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use super::*;

    fn fast(timeout_ms: u64) -> WaitOptions {
        WaitOptions {
            timeout: Duration::from_millis(timeout_ms),
            poll_interval: Duration::from_millis(5),
            cancel: None,
        }
    }

    #[tokio::test]
    async fn poll_succeeds_after_retries() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        poll(&fast(2000), "x", move || {
            let n = c.fetch_add(1, Ordering::SeqCst);
            async move {
                Ok(if n < 3 {
                    vec![NotReady {
                        object: "x".into(),
                        reason: "later".into(),
                    }]
                } else {
                    vec![]
                })
            }
        })
        .await
        .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn poll_times_out_with_last_pending() {
        let err = poll(&fast(50), "the thing", || async {
            Ok(vec![NotReady {
                object: "apps/v1 Deployment a/b".into(),
                reason: "0 of 1 replicas updated".into(),
            }])
        })
        .await
        .unwrap_err();
        let KubeError::WaitTimeout { pending, what, .. } = &err else {
            panic!("{err}");
        };
        assert_eq!(what, "the thing");
        assert_eq!(pending[0].reason, "0 of 1 replicas updated");
    }

    #[tokio::test]
    async fn poll_times_out_on_hung_check() {
        let err = poll(&fast(50), "hung", std::future::pending)
            .await
            .unwrap_err();
        assert!(matches!(err, KubeError::WaitTimeout { .. }));
    }

    #[tokio::test]
    async fn poll_is_cancellable() {
        let token = CancellationToken::new();
        let opts = fast(10_000).cancel_on(token.clone());
        let task = tokio::spawn(async move {
            poll(&opts, "forever", || async {
                Ok(vec![NotReady {
                    object: "x".into(),
                    reason: "never".into(),
                }])
            })
            .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        token.cancel();
        let err = task.await.unwrap().unwrap_err();
        assert!(matches!(err, KubeError::Cancelled { .. }), "{err}");
    }

    #[tokio::test]
    async fn poll_stops_on_terminal_failure() {
        let err = poll(&fast(2000), "job", || async {
            Err(KubeError::WaitFailed {
                object: "batch/v1 Job a/b".into(),
                reason: "Failed=True".into(),
            })
        })
        .await
        .unwrap_err();
        assert!(matches!(err, KubeError::WaitFailed { .. }));
    }

    #[test]
    fn stuck_namespace_deletion_says_why() {
        let long = "x".repeat(500);
        let obj: kube::api::DynamicObject = serde_json::from_value(serde_json::json!({
            "apiVersion": "v1",
            "kind": "Namespace",
            "metadata": {"name": "a", "deletionTimestamp": "2026-01-01T00:00:00Z"},
            "status": {"phase": "Terminating", "conditions": [
                {"type": "NamespaceDeletionDiscoveryFailure", "status": "True",
                 "message": "unable to retrieve metrics.k8s.io/v1beta1"},
                {"type": "NamespaceDeletionContentFailure", "status": "False",
                 "message": "all content deleted"},
                {"type": "NamespaceContentRemaining", "status": "True", "message": long},
            ]},
        }))
        .unwrap();
        let reason = deletion_reason(&obj);
        assert!(
            reason.starts_with("terminating; unable to retrieve metrics.k8s.io/v1beta1; xxx"),
            "{reason}"
        );
        assert!(reason.ends_with("..."), "{reason}");
        assert!(!reason.contains("all content deleted"), "{reason}");
        assert!(reason.len() < 350, "{}", reason.len());
    }
}

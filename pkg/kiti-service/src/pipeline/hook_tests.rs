// SPDX-License-Identifier: Apache-2.0
//! Chart hooks against an in-memory API server.

use std::time::Duration;

use kiti_kube::{ApplyOptions, parse_manifests};

use super::*;
use fake_api::FakeApi;

#[path = "../../../kiti-kube/tests/support/mod.rs"]
pub(super) mod fake_api;

const CRD: &str = "/apis/apiextensions.k8s.io/v1/customresourcedefinitions/widgets.example.com";
const WIDGET: &str = "/apis/example.com/v1/namespaces/apps/widgets/mine";

const CRD_BODY: &str = "spec:
  group: example.com
  scope: Namespaced
  names: {plural: widgets, singular: widget, kind: Widget}
  versions: [{name: v1, served: true, storage: true}]
";

/// A pre-install hook manifest with the given delete policy.
fn hook(api_version: &str, kind: &str, name: &str, weight: i64, policy: Option<&str>) -> String {
    let policy = policy.map_or_else(String::new, |p| {
        format!("    helm.sh/hook-delete-policy: {p}\n")
    });
    format!(
        "---\napiVersion: {api_version}\nkind: {kind}\nmetadata:\n  name: {name}\n  \
         annotations:\n    helm.sh/hook: pre-install\n    helm.sh/hook-weight: \"{weight}\"\n{policy}"
    )
}

/// The service and its pre-install hooks, rendered from a chart holding
/// `manifests`.
fn chart(manifests: &str) -> (ResolvedService, Vec<HookStep>) {
    let d = tempfile::tempdir().unwrap();
    let chart = d.path().join("app");
    std::fs::create_dir_all(chart.join("templates")).unwrap();
    std::fs::write(
        chart.join("Chart.yaml"),
        "apiVersion: v2\nname: app\nversion: 0.1.0\n",
    )
    .unwrap();
    std::fs::write(chart.join("templates/hooks.yaml"), manifests).unwrap();
    std::fs::write(
        d.path().join("catalog.yaml"),
        "apiVersion: kiti.dev/v1alpha1\nkind: ServiceCatalog\nmetadata: {name: t}\nspec:\n  services:\n    - {name: app, version: '0.1.0', namespace: apps, chart: {path: app}}\n",
    )
    .unwrap();
    std::fs::write(
        d.path().join("kit.yaml"),
        "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: t}\nspec:\n  cluster: {provider: kind}\n  services:\n    catalogs: [catalog.yaml]\n    selected: [{name: app}]\n",
    )
    .unwrap();
    let loaded = kiti_config::Loader::new()
        .load(&d.path().join("kit.yaml"))
        .unwrap();
    let mut svc = selected(&loaded).unwrap().remove(0);
    svc.timeout = Duration::from_millis(1500);
    let r = render_service(&svc, &chart, svc.values.clone(), RenderOptions::default()).unwrap();
    (svc, r.pre)
}

async fn run(client: &KubeClient, svc: &ResolvedService, hooks: &[HookStep]) -> Result<(), String> {
    run_hooks(client, svc, hooks, &DeployOptions::default())
        .await
        .map_err(|e| e.to_string())
}

/// A CRD hook is updated in place whatever its delete policy: deleting it
/// would take every custom resource along.
#[tokio::test]
async fn crd_hooks_are_never_deleted() {
    for policy in [None, Some("before-hook-creation,hook-succeeded")] {
        let api = FakeApi::start().await;
        let client = api.client().await;
        let crd = hook(
            "apiextensions.k8s.io/v1",
            "CustomResourceDefinition",
            "widgets.example.com",
            0,
            policy,
        );
        let (svc, hooks) = chart(&format!("{crd}{CRD_BODY}"));
        assert_eq!(hooks.len(), 1);
        run(&client, &svc, &hooks).await.unwrap();
        assert!(api.exists(CRD), "{policy:?}");
        let widget =
            "apiVersion: example.com/v1\nkind: Widget\nmetadata: {name: mine, namespace: apps}\n";
        client
            .apply(
                parse_manifests(widget, "w").unwrap(),
                &ApplyOptions::default(),
            )
            .await
            .unwrap();
        run(&client, &svc, &hooks).await.unwrap();
        assert_eq!(api.deleted(), Vec::<String>::new(), "{policy:?}");
        assert!(api.exists(WIDGET), "{policy:?}");
    }
}

const POD: &str = "/api/v1/namespaces/apps/pods/migrate";
const POD_BODY: &str = "spec: {restartPolicy: Never, containers: [{name: c, image: i}]}\n";

/// A hook Pod is done when it succeeded, not while it runs, however ready.
#[tokio::test]
async fn hook_pods_run_to_completion() {
    let ready = json!([{"type": "Ready", "status": "True"}]);
    for (status, want) in [
        (json!({"phase": "Succeeded"}), None),
        (
            json!({"phase": "Running", "conditions": ready}),
            Some("not complete after 1s: phase Running"),
        ),
        (
            json!({"phase": "Failed", "message": "boom"}),
            Some("pod failed: boom"),
        ),
    ] {
        let api = FakeApi::start().await;
        let client = api.client().await;
        api.status_on_create(POD, status.clone());
        let pod = hook("v1", "Pod", "migrate", 0, Some("hook-succeeded"));
        let (svc, hooks) = chart(&format!("{pod}{POD_BODY}"));
        let r = run(&client, &svc, &hooks).await;
        match want {
            None => assert_eq!(r, Ok(())),
            Some(why) => assert_eq!(
                r,
                Err(format!("hook v1 Pod apps/migrate failed: {why}")),
                "{status}"
            ),
        }
        // `hook-succeeded` applies once it did.
        assert_eq!(api.exists(POD), want.is_some());
    }
}

const JOB: &str = "/apis/batch/v1/namespaces/apps/jobs/migrate";
const JOB_ERROR: &str = "hook batch/v1 Job apps/migrate failed: Failed=True (BackoffLimitExceeded)";

fn failed_job() -> Value {
    json!({"conditions": [{"type": "Failed", "status": "True", "reason": "BackoffLimitExceeded"}]})
}

fn account(name: &str) -> String {
    format!("/api/v1/namespaces/apps/serviceaccounts/{name}")
}

/// `hook-failed` deletes a failed hook, so the next deploy runs it afresh;
/// without it the hook stays for inspection.
#[tokio::test]
async fn failed_hooks_are_deleted_when_asked() {
    for (policy, gone) in [
        ("hook-succeeded,hook-failed", true),
        ("hook-succeeded", false),
    ] {
        let api = FakeApi::start().await;
        let client = api.client().await;
        api.status_on_create(JOB, failed_job());
        let (svc, hooks) = chart(&hook("batch/v1", "Job", "migrate", 0, Some(policy)));
        assert_eq!(
            run(&client, &svc, &hooks).await,
            Err(JOB_ERROR.to_owned()),
            "{policy}"
        );
        assert_eq!(api.exists(JOB), !gone, "{policy}");
        let done = json!({"conditions": [{"type": "Complete", "status": "True"}]});
        api.status_on_create(JOB, done);
        assert_eq!(run(&client, &svc, &hooks).await.is_ok(), gone, "{policy}");
    }
}

/// When a hook fails, those before it did succeed: their `hook-succeeded`
/// applies, their `hook-failed` does not. Those after it never ran.
#[tokio::test]
async fn a_failure_applies_the_policies_of_earlier_hooks() {
    let api = FakeApi::start().await;
    let client = api.client().await;
    api.status_on_create(JOB, failed_job());
    let sa = |name: &str, weight, policy| hook("v1", "ServiceAccount", name, weight, Some(policy));
    let (svc, hooks) = chart(&format!(
        "{}{}{}{}",
        sa("before-succeeded", -2, "hook-succeeded"),
        sa("before-failed", -1, "hook-failed"),
        hook("batch/v1", "Job", "migrate", 0, Some("hook-failed")),
        sa("after", 1, "hook-failed"),
    ));
    assert_eq!(run(&client, &svc, &hooks).await, Err(JOB_ERROR.to_owned()));
    assert_eq!(api.deleted(), [JOB.to_owned(), account("before-succeeded")]);
    assert!(api.exists(&account("before-failed")));
    assert!(!api.exists(&account("after")));
}

/// A cleanup that fails does not hide why the hook failed, nor stop the rest.
#[tokio::test]
async fn a_failed_cleanup_does_not_mask_the_error() {
    let api = FakeApi::start().await;
    let client = api.client().await;
    api.status_on_create(JOB, failed_job());
    api.refuse_delete(JOB);
    let (svc, hooks) = chart(&format!(
        "{}{}",
        hook("v1", "ServiceAccount", "sa", -1, Some("hook-succeeded")),
        hook("batch/v1", "Job", "migrate", 0, Some("hook-failed")),
    ));
    assert_eq!(run(&client, &svc, &hooks).await, Err(JOB_ERROR.to_owned()));
    assert!(api.exists(JOB) && !api.exists(&account("sa")));
}

/// Cancelling is no failure of the hook: the next deploy waits for it again.
#[tokio::test]
async fn a_cancelled_hook_is_left_running() {
    let api = FakeApi::start().await;
    let client = api.client().await;
    let (svc, hooks) = chart(&hook("batch/v1", "Job", "migrate", 0, Some("hook-failed")));
    let cancel = CancellationToken::new();
    cancel.cancel();
    let opts = DeployOptions {
        cancel: Some(cancel),
        ..DeployOptions::default()
    };
    let err = run_hooks(&client, &svc, &hooks, &opts).await.unwrap_err();
    assert!(!is_hook_failure(&err), "{err}");
    assert!(api.exists(JOB));
}

/// An API error while a hook runs says nothing about the hook: it goes on.
#[tokio::test]
async fn api_errors_do_not_fail_a_running_hook() {
    for (kind, api_version, path, done) in [
        (
            "Job",
            "batch/v1",
            JOB,
            json!({"conditions": [{"type": "Complete", "status": "True"}]}),
        ),
        ("Pod", "v1", POD, json!({"phase": "Succeeded"})),
    ] {
        let api = FakeApi::start().await;
        let client = api.client().await;
        api.status_on_create(path, done);
        api.get_errors(path, 500, 1);
        let (svc, hooks) = chart(&hook(api_version, kind, "migrate", 0, Some("hook-failed")));
        assert_eq!(run(&client, &svc, &hooks).await, Ok(()));
        assert!(api.exists(path));
    }
}

/// They do count once the time is up.
#[tokio::test]
async fn api_errors_end_with_the_timeout() {
    let api = FakeApi::start().await;
    let client = api.client().await;
    api.get_errors(JOB, 500, 1000);
    let (svc, hooks) = chart(&hook("batch/v1", "Job", "migrate", 0, None));
    let err = run(&client, &svc, &hooks).await.unwrap_err();
    assert!(err.contains("not complete after 1s: API error"), "{err}");
    assert!(err.contains("no answers today"), "{err}");
}

/// Waiting does not help when the API refuses to answer. It says nothing
/// about the hook, which is left alone.
#[tokio::test]
async fn refused_access_ends_the_wait_at_once() {
    for code in [401, 403] {
        let api = FakeApi::start().await;
        let client = api.client().await;
        api.get_errors(JOB, code, 1000);
        let (mut svc, hooks) = chart(&hook("batch/v1", "Job", "migrate", 0, Some("hook-failed")));
        svc.timeout = Duration::from_mins(5);
        let opts = DeployOptions::default();
        let wait = run_hooks(&client, &svc, &hooks, &opts);
        let err = tokio::time::timeout(Duration::from_secs(5), wait)
            .await
            .expect("no wait")
            .unwrap_err();
        assert!(matches!(err, ServiceError::Kube(_)), "{err}");
        assert!(api.exists(JOB));
    }
}

/// Cancelling does not wait for the cleanup, nor hide why the hook failed.
#[tokio::test]
async fn cancelling_interrupts_the_cleanup() {
    let api = FakeApi::start().await;
    let client = api.client().await;
    api.status_on_create(JOB, failed_job());
    api.linger(JOB);
    let (svc, hooks) = chart(&hook("batch/v1", "Job", "migrate", 0, Some("hook-failed")));
    let cancel = CancellationToken::new();
    let opts = DeployOptions {
        cancel: Some(cancel.clone()),
        ..DeployOptions::default()
    };
    let cancel_later = async {
        while api.deleted().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel.cancel();
    };
    let both = async { tokio::join!(run_hooks(&client, &svc, &hooks, &opts), cancel_later).0 };
    let err = tokio::time::timeout(Duration::from_secs(5), both)
        .await
        .expect("the cleanup is interrupted")
        .unwrap_err();
    assert_eq!(err.to_string(), JOB_ERROR);
}

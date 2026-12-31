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

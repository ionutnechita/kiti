// SPDX-License-Identifier: Apache-2.0
//! Whose a service's namespace is, against an in-memory API server.

use super::hook_tests::fake_api::FakeApi;
use super::preview_tests::{config_map, kit, preview};
use super::*;

const NS: &str = "/api/v1/namespaces/apps";
const OTHERS: &str = "/api/v1/namespaces/apps/configmaps/theirs";
const APP: &str = "/api/v1/namespaces/apps/configmaps/app";
const WEB: &str = "/api/v1/namespaces/apps/configmaps/web";
const BOTH: &str = "[{name: app}, {name: web}]";

fn load(api: &FakeApi, dir: &tempfile::TempDir, selected: &str) -> LoadedKit {
    let (app, web) = (config_map("app", "x"), config_map("web", "x"));
    kit(api, dir.path(), selected, &app, &web)
}

fn insert_namespace(api: &FakeApi, metadata: &Value) {
    let mut ns = json!({"apiVersion": "v1", "kind": "Namespace", "metadata": metadata,
                        "status": {"phase": "Active"}});
    ns["metadata"]["name"] = "apps".into();
    api.insert(NS, ns);
}

/// A namespace somebody else created is used, and stays with what is in it.
#[tokio::test]
async fn a_namespace_of_somebody_else_stays() {
    let api = FakeApi::start().await;
    let d = tempfile::tempdir().unwrap();
    insert_namespace(&api, &json!({"labels": {"team": "a"}}));
    api.insert(
        OTHERS,
        json!({"apiVersion": "v1", "kind": "ConfigMap",
               "metadata": {"name": "theirs", "namespace": "apps"}}),
    );

    let loaded = load(&api, &d, BOTH);
    deploy(&loaded, false, None).await.unwrap();
    deploy(&loaded, false, None).await.unwrap();
    assert!(api.exists(APP) && api.exists(WEB));

    let r = remove(&loaded, "app").await.unwrap().unwrap();
    assert_eq!((r.deleted, r.kept), (1, Vec::new()));
    deploy(&load(&api, &d, "[]"), false, None).await.unwrap();
    assert!(!api.exists(APP) && !api.exists(WEB));
    assert!(api.exists(NS) && api.exists(OTHERS), "deleted");
    assert!(!api.writes().iter().any(|(_, path, _)| path == NS));
}

/// Nor does a dry run list it.
#[tokio::test]
async fn a_dry_run_leaves_out_a_namespace_of_somebody_else() {
    let api = FakeApi::start().await;
    let d = tempfile::tempdir().unwrap();
    insert_namespace(&api, &json!({}));
    let r = preview(&api, &load(&api, &d, BOTH)).await;
    for i in 0..2 {
        let changes = &r["deployed"][i]["changes"];
        let created = changes["create"].as_array().unwrap();
        assert_eq!(created.len(), 1, "{changes}");
        assert_eq!(created[0]["kind"], "ConfigMap");
        assert_eq!(changes["configure"], json!([]));
    }
}

/// Deployed again and again, a namespace kiti created stays a member: also
/// when an interrupted run only created it for a hook, and when the service
/// it belonged to is gone and the next one takes it over.
#[tokio::test]
async fn a_namespace_of_kiti_is_removed() {
    let d = tempfile::tempdir().unwrap();
    for before in [
        None,
        Some(json!({"app.kubernetes.io/managed-by": "kiti"})),
        Some(json!({"app.kubernetes.io/managed-by": "kiti", "kiti.dev/inventory": "svc-app"})),
    ] {
        let api = FakeApi::start().await;
        if let Some(labels) = before {
            insert_namespace(&api, &json!({"labels": labels}));
        }
        let loaded = load(&api, &d, BOTH);
        deploy(&loaded, false, None).await.unwrap();
        deploy(&loaded, false, None).await.unwrap();
        assert!(api.exists(NS) && api.deleted().is_empty());

        // `app` goes, `web` keeps the namespace.
        deploy(&load(&api, &d, "[{name: web}]"), false, None)
            .await
            .unwrap();
        assert!(!api.exists(APP) && api.exists(WEB));
        deploy(&load(&api, &d, "[]"), false, None).await.unwrap();
        assert!(!api.exists(NS));
    }
}

/// It is about to go: the one created after it is kiti's.
#[tokio::test]
async fn a_namespace_being_deleted_is_created_again() {
    let api = FakeApi::start().await;
    let d = tempfile::tempdir().unwrap();
    insert_namespace(&api, &json!({"deletionTimestamp": "2026-01-01T00:00:00Z"}));
    deploy(&load(&api, &d, BOTH), false, None).await.unwrap();
    assert!(api.writes().iter().any(|(m, p, _)| m == "PATCH" && p == NS));
}

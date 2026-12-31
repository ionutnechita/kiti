// SPDX-License-Identifier: Apache-2.0
//! Removing services from an in-memory API server.

use super::hook_tests::fake_api::FakeApi;
use super::*;

const NS: &str = "/api/v1/namespaces/apps";
const PVC: &str = "/api/v1/namespaces/apps/persistentvolumeclaims/data";

/// A kit whose service `app` is a claim to keep, deployed to `api`; the
/// kit's directory. `selected`: YAML list of the services selected.
fn kit(api: &FakeApi, dir: &std::path::Path, selected: &str) -> LoadedKit {
    let write = |path: &str, text: &str| {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(".kiti/run/kubeconfig", &api.kubeconfig());
    write(
        "app.yaml",
        "apiVersion: v1\nkind: PersistentVolumeClaim\nmetadata:\n  name: data\n  annotations: {helm.sh/resource-policy: keep}\n",
    );
    write(
        "catalog.yaml",
        "apiVersion: kiti.dev/v1alpha1\nkind: ServiceCatalog\nmetadata: {name: t}\nspec:\n  services:\n    - {name: app, version: '0.1.0', namespace: apps, manifests: {path: app.yaml}}\n",
    );
    write(
        "kit.yaml",
        &format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: t}}\nspec:\n  cluster: {{provider: kind}}\n  services:\n    catalogs: [catalog.yaml]\n    selected: {selected}\n"
        ),
    );
    kiti_config::Loader::new()
        .load(&dir.join("kit.yaml"))
        .unwrap()
}

/// The user learns what was left behind, also when that is everything.
#[tokio::test]
async fn kept_objects_are_reported() {
    let api = FakeApi::start().await;
    api.status_on_create(PVC, json!({"phase": "Bound"}));
    let d = tempfile::tempdir().unwrap();
    let app = json!([
        {"object": "v1 PersistentVolumeClaim apps/data", "reason": "helm.sh/resource-policy: keep"},
        {"object": "v1 Namespace apps",
         "reason": "holds v1 PersistentVolumeClaim apps/data (helm.sh/resource-policy: keep)"},
    ]);

    // Deselected.
    deploy(&kit(&api, d.path(), "[{name: app}]"), false, None)
        .await
        .unwrap();
    let r = deploy(&kit(&api, d.path(), "[]"), false, None)
        .await
        .unwrap();
    let r = serde_json::to_value(r).unwrap();
    assert_eq!(r["removed"], json!(["app"]));
    assert_eq!(r["kept"]["app"], app);

    // Removed by name.
    let loaded = kit(&api, d.path(), "[{name: app}]");
    deploy(&loaded, false, None).await.unwrap();
    let r = serde_json::to_value(remove(&loaded, "app").await.unwrap()).unwrap();
    assert_eq!(r, json!({"deleted": 0, "kept": app}));
    assert!(api.exists(PVC) && api.exists(NS));

    // No longer installed.
    let r = serde_json::to_value(remove(&loaded, "app").await.unwrap()).unwrap();
    assert_eq!(r, Value::Null);
}

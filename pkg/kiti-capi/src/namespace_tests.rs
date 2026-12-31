// SPDX-License-Identifier: Apache-2.0
//! Whose the cluster's namespace is, against an in-memory API server.

use fake_api::FakeApi;

use super::*;

#[path = "../../kiti-kube/tests/support/mod.rs"]
mod fake_api;

const NS: &str = "/api/v1/namespaces/edge";
const OTHERS: &str = "/api/v1/namespaces/edge/configmaps/theirs";
const OURS: &str = "/api/v1/namespaces/edge/configmaps/ours";

fn namespace(labels: &Value) -> Value {
    json!({
        "apiVersion": "v1", "kind": "Namespace",
        "metadata": {"name": "edge", "labels": labels}, "status": {"phase": "Active"},
    })
}

fn config_map(name: &str) -> Value {
    json!({
        "apiVersion": "v1", "kind": "ConfigMap",
        "metadata": {"name": name, "namespace": "edge"},
    })
}

/// What `cluster build` applies.
async fn build(capi: &Capi, api: &FakeApi) {
    capi.apply_workload(&api.client().await, vec![config_map("ours")])
        .await
        .unwrap();
}

/// What `cluster remove` deletes.
async fn remove(capi: &Capi, api: &FakeApi) {
    api.client()
        .await
        .delete_set(&capi.inventory().unwrap(), &delete_options())
        .await
        .unwrap();
}

/// A shared management cluster has a namespace named like the kit.
#[tokio::test]
async fn a_namespace_of_somebody_else_stays() {
    let mock = mock::Mgmt::start(&[]).await;
    let capi = mock.capi(&[]);
    for labels in [
        json!({"team": "a"}),
        // Another kit's service.
        json!({"app.kubernetes.io/managed-by": "kiti", "kiti.dev/inventory": "svc-app"}),
    ] {
        let api = FakeApi::start().await;
        api.insert(NS, namespace(&labels));
        api.insert(OTHERS, config_map("theirs"));
        // Building again changes nothing about that.
        build(&capi, &api).await;
        build(&capi, &api).await;
        assert!(api.exists(OURS));
        remove(&capi, &api).await;
        assert!(api.exists(NS) && api.exists(OTHERS), "deleted");
        assert!(!api.exists(OURS));
        assert!(!api.writes().iter().any(|(_, path, _)| path == NS));
    }
}

/// Created by kiti: also when the run that did stopped before the record was
/// written, and by kiti 0.1.0, which both leave just the label.
#[tokio::test]
async fn a_namespace_of_kiti_is_removed() {
    let mock = mock::Mgmt::start(&[]).await;
    let capi = mock.capi(&[]);
    let api = FakeApi::start().await;
    build(&capi, &api).await;
    // A member stays one: it is not pruned.
    build(&capi, &api).await;
    assert!(api.exists(NS) && api.exists(OURS) && api.deleted().is_empty());
    remove(&capi, &api).await;
    assert!(!api.exists(NS));

    api.insert(NS, namespace(&json!({"kiti.dev/inventory": "capi-edge"})));
    build(&capi, &api).await;
    remove(&capi, &api).await;
    assert!(!api.exists(NS));
}

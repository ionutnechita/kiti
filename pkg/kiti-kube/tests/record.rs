// SPDX-License-Identifier: Apache-2.0
//! What the record of a set holds when applying it is interrupted or fails.

use kiti_kube::{
    ApplyOptions, ApplySetOptions, DeleteAction, DeleteOptions, Inventory, KubeClient,
    parse_manifests,
};
use serde_json::json;
use support::FakeApi;

mod support;

const RECORD: &str = "/api/v1/namespaces/kube-system/configmaps/kiti-inventory-a";
const NS: &str = "/api/v1/namespaces/demo";
const WIDGET: &str = "/apis/example.com/v1/namespaces/demo/widgets/w";

const NAMESPACE: &str = "apiVersion: v1\nkind: Namespace\nmetadata: {name: demo}\n---\n";

/// Without a namespace: the default one is filled in.
fn config(name: &str) -> String {
    format!("apiVersion: v1\nkind: ConfigMap\nmetadata: {{name: {name}}}\n---\n")
}

fn config_path(name: &str) -> String {
    format!("{NS}/configmaps/{name}")
}

fn crd(versions: &[&str]) -> String {
    let versions: Vec<String> = versions
        .iter()
        .map(|v| format!("{{name: {v}, served: true, storage: {}}}", *v == "v1"))
        .collect();
    let versions = versions.join(", ");
    format!(
        "apiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\n\
         metadata: {{name: widgets.example.com}}\nspec:\n  group: example.com\n  scope: Namespaced\n\
         \x20 names: {{plural: widgets, singular: widget, kind: Widget}}\n  versions: [{versions}]\n---\n"
    )
}

fn widget(name: &str, version: &str) -> String {
    format!("apiVersion: example.com/{version}\nkind: Widget\nmetadata: {{name: {name}}}\n---\n")
}

fn options(dry_run: bool) -> ApplySetOptions {
    ApplySetOptions {
        apply: ApplyOptions {
            dry_run,
            default_namespace: Some("demo".into()),
            ..ApplyOptions::default()
        },
        prune: true,
        ..ApplySetOptions::default()
    }
}

async fn apply(kube: &KubeClient, text: &str) -> Result<kiti_kube::ApplySetReport, String> {
    let objects = parse_manifests(text, "t").unwrap();
    kube.apply_set(&Inventory::new("a").unwrap(), objects, &options(false))
        .await
        .map_err(|e| e.with_cause())
}

/// What removing the set did, by `kind/name`.
async fn remove(kube: &KubeClient) -> Vec<(String, DeleteAction)> {
    kube.delete_set(&Inventory::new("a").unwrap(), &DeleteOptions::default())
        .await
        .unwrap()
        .into_iter()
        .map(|r| (format!("{}/{}", r.object.kind, r.object.name), r.action))
        .collect()
}

/// Killed during the first installation: removing the set finds what was
/// created (a custom resource of the set's own CRD, in the default
/// namespace, too), and only that.
#[tokio::test]
async fn a_killed_first_apply_is_removed_completely() {
    let webhooks = |name: &str| {
        format!(
            "apiVersion: admissionregistration.k8s.io/v1\nkind: ValidatingWebhookConfiguration\n\
             metadata: {{name: {name}}}\n---\n"
        )
    };
    let api = FakeApi::start().await;
    let kube = api.client().await;
    let text = format!(
        "{NAMESPACE}{}{}{}{}{}",
        crd(&["v1"]),
        config("mine"),
        widget("w", "v1"),
        webhooks("never"),
        webhooks("theirs"),
    );
    api.hang(WIDGET);
    api.killed_at(WIDGET, Box::pin(apply(&kube, &text))).await;
    // Made by somebody else, before kiti got to it.
    let theirs = "/apis/admissionregistration.k8s.io/v1/validatingwebhookconfigurations/theirs";
    api.insert(
        theirs,
        json!({"apiVersion": "admissionregistration.k8s.io/v1",
               "kind": "ValidatingWebhookConfiguration", "metadata": {"name": "theirs"}}),
    );

    let removed = remove(&kube).await;
    let of = |name: &str| removed.iter().find(|(n, _)| n == name).map(|(_, a)| a);
    for ours in ["Widget/w", "ConfigMap/mine", "Namespace/demo"] {
        assert_eq!(
            of(ours),
            Some(&DeleteAction::Deleted),
            "{ours}: {removed:?}"
        );
    }
    assert_eq!(
        of("ValidatingWebhookConfiguration/never"),
        Some(&DeleteAction::NotFound)
    );
    assert!(
        matches!(
            of("ValidatingWebhookConfiguration/theirs"),
            Some(DeleteAction::Kept(_))
        ),
        "{removed:?}"
    );
    assert!(api.exists(theirs) && !api.exists(RECORD));
}

/// An object the server did not let kiti take over stays its owner's, also
/// when the next version of the set does not have it.
#[tokio::test]
async fn a_refused_object_is_never_deleted() {
    for theirs in [json!({}), json!({"kiti.dev/inventory": "b"})] {
        for by_pruning in [false, true] {
            let api = FakeApi::start().await;
            let kube = api.client().await;
            let foreign = config_path("theirs");
            api.insert(
                &foreign,
                json!({"apiVersion": "v1", "kind": "ConfigMap",
                       "metadata": {"name": "theirs", "namespace": "demo", "labels": theirs}}),
            );
            api.patch_error(&foreign, 403);
            let text = config("mine") + &config("theirs");
            let err = apply(&kube, &text).await.unwrap_err();
            assert!(err.contains("no applies today"), "{err}");
            if by_pruning {
                apply(&kube, &config("other")).await.unwrap();
            } else {
                remove(&kube).await;
            }
            assert_eq!(api.deleted()[0], config_path("mine"));
            assert!(api.exists(&foreign) && !api.deleted().contains(&foreign));
            assert_eq!(api.object(&foreign)["metadata"]["labels"], theirs);
        }
    }
}

/// Killed during an upgrade: what either version has is still known.
#[tokio::test]
async fn a_killed_upgrade_forgets_nothing() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    apply(&kube, &(config("a") + &config("b"))).await.unwrap();
    api.hang(&config_path("c"));
    let next = config("a") + &config("c");
    api.killed_at(&config_path("c"), Box::pin(apply(&kube, &next)))
        .await;
    assert!(api.exists(&config_path("b")));

    apply(&kube, &config("a")).await.unwrap();
    assert_eq!(api.deleted(), [config_path("b"), config_path("c")]);
    let inv = Inventory::new("a").unwrap();
    assert_eq!(
        kube.inventory_objects(&inv).await.unwrap().unwrap().len(),
        1
    );
}

/// The record is written first: when that fails, nothing was created.
#[tokio::test]
async fn nothing_is_applied_without_a_record() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    api.patch_error(RECORD, 500);
    apply(&kube, &config("a")).await.unwrap_err();
    assert!(!api.exists(&config_path("a")));
}

/// Failing to update the record does not hide why applying failed.
#[tokio::test]
async fn the_first_error_is_reported() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    let set = |version| widget("w", version) + &widget("z", version);
    let crd = crd(&["v1", "v2"]);
    apply(&kube, &format!("{crd}{}", set("v1"))).await.unwrap();
    api.patch_error(RECORD, 500);
    api.patch_error("/apis/example.com/v2/namespaces/demo/widgets/z", 500);
    let err = apply(&kube, &format!("{crd}{}", set("v2")))
        .await
        .unwrap_err();
    assert!(err.contains("Widget demo/z"), "{err}");
}

/// A dry run leaves the record as it is, or missing.
#[tokio::test]
async fn a_dry_run_records_nothing() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    let inv = Inventory::new("a").unwrap();
    let dry = |text: String| {
        let (kube, inv) = (&kube, &inv);
        async move {
            let objects = parse_manifests(&text, "t").unwrap();
            kube.apply_set(inv, objects, &options(true)).await.unwrap();
        }
    };
    dry(NAMESPACE.to_owned() + &config("a")).await;
    assert!(!api.exists(RECORD));
    apply(&kube, &(NAMESPACE.to_owned() + &config("a")))
        .await
        .unwrap();
    let before = api.object(RECORD);
    dry(NAMESPACE.to_owned() + &config("b")).await;
    assert_eq!(api.object(RECORD), before);
}

const GADGET: &str = "/apis/example.com/v1/gadgets/g";

/// Somebody (an operator) installs the CRD of a cluster-scoped kind.
fn serve_gadgets(api: &FakeApi) {
    api.insert(
        "/apis/apiextensions.k8s.io/v1/customresourcedefinitions/gadgets.example.com",
        json!({"apiVersion": "apiextensions.k8s.io/v1", "kind": "CustomResourceDefinition",
               "metadata": {"name": "gadgets.example.com"},
               "spec": {"group": "example.com", "scope": "Cluster",
                        "names": {"plural": "gadgets", "singular": "gadget", "kind": "Gadget"},
                        "versions": [{"name": "v1", "served": true, "storage": true}]},
               "status": {"conditions": [{"type": "Established", "status": "True"}]}}),
    );
}

/// The scope of a kind that is not served yet is not known. An object
/// recorded with a namespace it turns out not to have is not pruned once it
/// is applied, listed for pruning, nor recorded twice.
#[tokio::test]
async fn a_kind_served_later_may_be_cluster_scoped() {
    let gadget = "apiVersion: example.com/v1\nkind: Gadget\nmetadata: {name: g}\n---\n";
    let inv = Inventory::new("a").unwrap();
    let recorded = async |kube: &KubeClient| {
        let refs = kube.inventory_objects(&inv).await.unwrap().unwrap();
        refs.iter().map(ToString::to_string).collect::<Vec<_>>()
    };
    let api = FakeApi::start().await;
    let kube = api.client().await;
    apply(&kube, gadget).await.unwrap_err();
    serve_gadgets(&api);

    // Killed right after it was applied: one member, not two.
    api.hang(GADGET);
    api.killed_at(GADGET, Box::pin(apply(&kube, gadget))).await;
    api.recover();
    assert_eq!(recorded(&kube).await, ["example.com/v1 Gadget g"]);

    // From the guess again.
    let mut record = api.object(RECORD);
    let text = record["data"]["objects"].as_str().unwrap();
    let mut guess: serde_json::Value = serde_json::from_str(text).unwrap();
    guess[0]["namespace"] = "demo".into();
    record["data"]["objects"] = guess.to_string().into();
    api.insert(RECORD, record);
    assert_eq!(recorded(&kube).await, ["example.com/v1 Gadget demo/g"]);
    let objects = parse_manifests(gadget, "t").unwrap();
    let dry = kube.apply_set(&inv, objects, &options(true)).await.unwrap();
    assert_eq!(dry.pruned, []);
    let report = apply(&kube, gadget).await.unwrap();
    assert_eq!(report.pruned, []);
    assert!(api.exists(GADGET) && api.deleted().is_empty());
    assert_eq!(recorded(&kube).await, ["example.com/v1 Gadget g"]);

    // The next version of the set does not have it.
    apply(&kube, &config("a")).await.unwrap();
    assert_eq!(api.deleted(), [GADGET]);
}

/// The guess is enough to find an object the set no longer has.
#[tokio::test]
async fn a_guessed_namespace_does_not_hide_a_dropped_object() {
    let gadget = "apiVersion: example.com/v1\nkind: Gadget\nmetadata: {name: g}\n---\n";
    let api = FakeApi::start().await;
    let kube = api.client().await;
    apply(&kube, gadget).await.unwrap_err();
    serve_gadgets(&api);
    api.insert(
        GADGET,
        json!({"apiVersion": "example.com/v1", "kind": "Gadget",
               "metadata": {"name": "g", "labels": {"kiti.dev/inventory": "a"}}}),
    );
    apply(&kube, &config("a")).await.unwrap();
    assert_eq!(api.deleted(), [GADGET]);
}

/// The CRD is missing on the first deploy and installed before the second:
/// what the second applies is not pruned by it.
#[tokio::test]
async fn an_object_just_applied_is_not_pruned() {
    let gadget = "apiVersion: example.com/v1\nkind: Gadget\nmetadata: {name: g}\n---\n";
    let api = FakeApi::start().await;
    let kube = api.client().await;
    apply(&kube, gadget).await.unwrap_err();
    serve_gadgets(&api);
    let report = apply(&kube, gadget).await.unwrap();
    assert_eq!(report.pruned, []);
    assert!(api.exists(GADGET));
}

/// The set still records the guess, and another set took the object over
/// earlier in the same deploy: the preview does not announce its deletion.
#[tokio::test]
async fn a_preview_knows_a_guessed_object_was_taken_over() {
    let gadget = "apiVersion: example.com/v1\nkind: Gadget\nmetadata: {name: g}\n---\n";
    let api = FakeApi::start().await;
    let kube = api.client().await;
    apply(&kube, gadget).await.unwrap_err();
    serve_gadgets(&api);
    api.insert(
        GADGET,
        json!({"apiVersion": "example.com/v1", "kind": "Gadget",
               "metadata": {"name": "g", "labels": {"kiti.dev/inventory": "a"}}}),
    );
    api.insert(
        NS,
        json!({"apiVersion": "v1", "kind": "Namespace", "metadata": {"name": "demo"}}),
    );
    let mut dry = options(true);
    let taken = kiti_kube::ObjectRef::new("example.com/v1", "Gadget", None, "g");
    dry.delete.expected.applied(&taken, "b");
    let objects = parse_manifests(&config("a"), "t").unwrap();
    let inv = Inventory::new("a").unwrap();
    let report = kube.apply_set(&inv, objects, &dry).await.unwrap();
    let would_delete = |r: &kiti_kube::DeleteResult| r.action == DeleteAction::WouldDelete;
    assert!(
        !report.pruned.iter().any(would_delete),
        "{:?}",
        report.pruned
    );
}

/// A member recorded while its kind was cluster-scoped says nothing about
/// the kind now: two objects of one name stay two members.
#[tokio::test]
async fn an_old_scope_does_not_merge_new_members() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    let two = |ns: &str| widget("w", "v1").replace("name: w", &format!("name: w, namespace: {ns}"));
    let text = NAMESPACE.to_owned()
        + &NAMESPACE.replace("demo", "two")
        + &crd(&["v1"])
        + &two("demo")
        + &two("two");
    apply(&kube, &text).await.unwrap();
    let mut record = api.object(RECORD);
    let members = record["data"]["objects"].as_str().unwrap();
    let mut members: Vec<serde_json::Value> = serde_json::from_str(members).unwrap();
    let mut old = members
        .iter()
        .find(|o| o["kind"] == "Widget")
        .unwrap()
        .clone();
    old.as_object_mut().unwrap().remove("namespace");
    old["name"] = "old".into();
    members.push(old);
    record["data"]["objects"] = serde_json::Value::from(members).to_string().into();
    api.insert(RECORD, record);

    let mut keep = options(false);
    keep.prune = false;
    let inv = Inventory::new("a").unwrap();
    let objects = parse_manifests(&text, "t").unwrap();
    kube.apply_set(&inv, objects, &keep).await.unwrap();
    let refs = kube.inventory_objects(&inv).await.unwrap().unwrap();
    let widgets: Vec<_> = refs
        .iter()
        .filter(|r| r.kind == "Widget" && r.name == "w")
        .map(|r| r.namespace.as_deref())
        .collect();
    assert_eq!(widgets, [Some("demo"), Some("two")]);
}

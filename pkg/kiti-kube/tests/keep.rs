// SPDX-License-Identifier: Apache-2.0
//! `helm.sh/resource-policy: keep` when pruning and removing a set.

use std::time::Duration;

use kiti_kube::{
    ApplySetOptions, ApplySetReport, CancellationToken, DeleteAction, DeleteOptions, DeleteResult,
    Inventory, KubeClient, KubeError, ObjectRef, WaitOptions, parse_manifests,
};
use support::FakeApi;

mod support;

const NS: &str = "/api/v1/namespaces/demo";
const ACCOUNTS: &str = "/api/v1/namespaces/demo/serviceaccounts";
const PVC: &str = "/api/v1/namespaces/demo/persistentvolumeclaims/data";
const CM: &str = "/api/v1/namespaces/demo/configmaps/cfg";
const CRD: &str = "/apis/apiextensions.k8s.io/v1/customresourcedefinitions/widgets.example.com";
const MEMBER: &str = "/apis/example.com/v1/namespaces/demo/widgets/member";
const USERS: &str = "/apis/example.com/v1/namespaces/other/widgets/users";

const NAMESPACE: &str = "apiVersion: v1\nkind: Namespace\nmetadata: {name: demo}\n---\n";
const CONFIG: &str =
    "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: cfg, namespace: demo}\n---\n";

/// The annotations of an object with the policy `value`.
fn policy(value: Option<&str>) -> String {
    value.map_or_else(String::new, |v| {
        format!(", annotations: {{helm.sh/resource-policy: '{v}'}}")
    })
}

fn pvc(keep: Option<&str>) -> String {
    format!(
        "apiVersion: v1\nkind: PersistentVolumeClaim\nmetadata: {{name: data, namespace: demo{}}}\n---\n",
        policy(keep)
    )
}

fn crd(keep: Option<&str>) -> String {
    format!(
        "apiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\n\
         metadata: {{name: widgets.example.com{}}}\nspec:\n  group: example.com\n  scope: Namespaced\n\
         \x20 names: {{plural: widgets, singular: widget, kind: Widget}}\n\
         \x20 versions: [{{name: v1, served: true, storage: true}}]\n---\n",
        policy(keep)
    )
}

fn widget(name: &str, ns: &str, keep: Option<&str>) -> String {
    format!(
        "apiVersion: example.com/v1\nkind: Widget\nmetadata: {{name: {name}, namespace: {ns}{}}}\n---\n",
        policy(keep)
    )
}

async fn apply(kube: &KubeClient, set: &str, text: &str, dry_run: bool) -> ApplySetReport {
    let mut opts = ApplySetOptions {
        prune: true,
        ..ApplySetOptions::default()
    };
    opts.delete.dry_run = dry_run;
    kube.apply_set(
        &Inventory::new(set).unwrap(),
        parse_manifests(text, "t").unwrap(),
        &opts,
    )
    .await
    .unwrap()
}

async fn remove(kube: &KubeClient, set: &str, dry_run: bool) -> Vec<DeleteResult> {
    let opts = DeleteOptions {
        dry_run,
        ..DeleteOptions::default()
    };
    kube.delete_set(&Inventory::new(set).unwrap(), &opts)
        .await
        .unwrap()
}

/// `(kind, reason)` of the objects kept.
fn kept(results: &[DeleteResult]) -> Vec<(&str, &str)> {
    results
        .iter()
        .filter_map(|r| match &r.action {
            DeleteAction::Kept(why) => Some((r.object.kind.as_str(), why.as_str())),
            _ => None,
        })
        .collect()
}

const ANNOTATED: &str = "helm.sh/resource-policy: keep";
const HOLDS_PVC: &str = "holds v1 PersistentVolumeClaim demo/data (helm.sh/resource-policy: keep)";

/// Removing a set leaves the annotated object and its namespace, in a dry
/// run too; the set can be deployed again, or another take the object over.
#[tokio::test]
async fn a_kept_object_survives_removal_with_its_namespace() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    // Helm ignores case and surrounding space.
    let set = format!("{NAMESPACE}{CONFIG}{}", pvc(Some(" Keep ")));
    apply(&kube, "a", &set, false).await;

    let want = [
        ("PersistentVolumeClaim", ANNOTATED),
        ("Namespace", HOLDS_PVC),
    ];
    assert_eq!(kept(&remove(&kube, "a", true).await), want);
    assert!(api.exists(CM));
    assert_eq!(kept(&remove(&kube, "a", false).await), want);
    assert_eq!(api.deleted()[0], CM);
    assert!(api.exists(PVC) && api.exists(NS) && !api.exists(CM));
    let a = Inventory::new("a").unwrap();
    assert!(kube.inventory_objects(&a).await.unwrap().is_none());

    // Deployed again without the claim: it is no member any more, and its
    // namespace still has to stay.
    apply(&kube, "a", &format!("{NAMESPACE}{CONFIG}"), false).await;
    assert_eq!(
        kept(&remove(&kube, "a", false).await),
        [("Namespace", HOLDS_PVC)]
    );
    assert!(api.exists(PVC));

    // Taken over by another set, which no longer asks to keep it.
    apply(&kube, "b", &format!("{NAMESPACE}{}", pvc(None)), false).await;
    assert_eq!(kept(&remove(&kube, "b", false).await), []);
    assert!(!api.exists(PVC) && !api.exists(NS));
}

/// An object the new version of a set no longer has is not pruned.
#[tokio::test]
async fn a_kept_object_is_not_pruned() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    let old = format!("{NAMESPACE}{CONFIG}{}", pvc(Some("keep")));
    apply(&kube, "a", &old, false).await;
    for dry_run in [true, false] {
        let report = apply(&kube, "a", NAMESPACE, dry_run).await;
        assert_eq!(report.pruned.len(), 2);
        assert_eq!(kept(&report.pruned), [("PersistentVolumeClaim", ANNOTATED)]);
        assert_eq!(api.exists(CM), dry_run);
        assert!(api.exists(PVC));
    }
    let record = kube
        .inventory_objects(&Inventory::new("a").unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(record, [ObjectRef::new("v1", "Namespace", None, "demo")]);
}

/// Only `keep` keeps.
#[tokio::test]
async fn other_policies_do_not_keep() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    let set = format!("{NAMESPACE}{}", pvc(Some("delete")));
    apply(&kube, "a", &set, false).await;
    assert_eq!(kept(&remove(&kube, "a", false).await), []);
    assert!(!api.exists(PVC) && !api.exists(NS));
}

/// A kept CRD keeps the custom resources made by others; the set's own go.
#[tokio::test]
async fn a_kept_crd_keeps_its_instances() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    let set = format!(
        "{NAMESPACE}{}{}",
        crd(Some("keep")),
        widget("member", "demo", None)
    );
    apply(&kube, "a", &set, false).await;
    let users = parse_manifests(&widget("users", "other", None), "u").unwrap();
    kube.apply(users, &kiti_kube::ApplyOptions::default())
        .await
        .unwrap();
    let results = remove(&kube, "a", false).await;
    assert_eq!(kept(&results), [("CustomResourceDefinition", ANNOTATED)]);
    assert_eq!(api.deleted()[0], MEMBER);
    assert!(api.exists(CRD) && api.exists(USERS));
    assert!(!api.exists(MEMBER) && !api.exists(NS));
}

/// A custom resource to keep needs its CRD, annotated or not. Without one,
/// the CRD goes with every instance.
#[tokio::test]
async fn a_kept_instance_keeps_its_crd() {
    for keep in [Some("keep"), None] {
        let api = FakeApi::start().await;
        let kube = api.client().await;
        apply(&kube, "a", &crd(None), false).await;
        let users = parse_manifests(&widget("users", "other", keep), "u").unwrap();
        kube.apply(users, &kiti_kube::ApplyOptions::default())
            .await
            .unwrap();
        let why = "holds example.com/v1 Widget other/users (helm.sh/resource-policy: keep)";
        let want: Vec<_> = keep
            .map(|_| ("CustomResourceDefinition", why))
            .into_iter()
            .collect();
        for dry_run in [true, false] {
            assert_eq!(kept(&remove(&kube, "a", dry_run).await), want);
        }
        assert_eq!(api.exists(USERS), keep.is_some());
        assert_eq!(api.exists(CRD), keep.is_some());
        // The user's own object goes before the CRD, not with it.
        assert_eq!(api.deleted().contains(&USERS.to_owned()), keep.is_none());
    }
}

/// Custom resources in the namespace that goes are deleted while the set's
/// operators still run to clear their finalizers, though their CRD stays;
/// not when the namespace stays.
#[tokio::test]
async fn instances_in_a_doomed_namespace_go_first() {
    for keep_ns in [false, true] {
        let api = FakeApi::start().await;
        let kube = api.client().await;
        let mut set = format!("{NAMESPACE}{CONFIG}{}", crd(Some("keep")));
        if keep_ns {
            set += &pvc(Some("keep"));
        }
        apply(&kube, "a", &set, false).await;
        let text = widget("runtime", "demo", None) + &widget("users", "other", None);
        let made = parse_manifests(&text, "u").unwrap();
        kube.apply(made, &kiti_kube::ApplyOptions::default())
            .await
            .unwrap();
        remove(&kube, "a", false).await;
        let runtime = MEMBER.replace("member", "runtime");
        let want = if keep_ns {
            vec![CM]
        } else {
            vec![runtime.as_str(), CM, NS]
        };
        assert_eq!(api.deleted()[..want.len()], want);
        assert_eq!(api.exists(&runtime), keep_ns);
        assert!(api.exists(CRD) && api.exists(USERS));
    }
}

async fn try_remove(kube: &KubeClient, set: &str) -> Result<Vec<DeleteResult>, String> {
    kube.delete_set(&Inventory::new(set).unwrap(), &DeleteOptions::default())
        .await
        .map_err(|e| e.to_string())
}

/// Kinds that cannot be deleted do not go with a namespace: whether they
/// can be listed does not matter.
#[tokio::test]
async fn undeletable_kinds_are_not_checked() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    apply(&kube, "a", &format!("{NAMESPACE}{CONFIG}"), false).await;
    api.list_error(
        "/apis/metrics.k8s.io/v1beta1/namespaces/demo/pods",
        Some(500),
    );
    assert_eq!(kept(&try_remove(&kube, "a").await.unwrap()), []);
    assert!(!api.exists(NS));
}

/// When a namespace cannot be checked nothing of the set is deleted, and
/// removing it works once the check does.
#[tokio::test]
async fn an_unchecked_namespace_stops_the_removal_before_it_starts() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    apply(&kube, "a", &format!("{NAMESPACE}{CONFIG}"), false).await;
    api.list_error(ACCOUNTS, Some(403));
    let err = try_remove(&kube, "a").await.unwrap_err();
    assert_eq!(api.deleted(), Vec::<String>::new());
    for part in ["`demo`", "v1 ServiceAccount", "no lists today"] {
        assert!(err.contains(part), "{err}");
    }
    api.list_error(ACCOUNTS, None);
    try_remove(&kube, "a").await.unwrap();
    assert!(!api.exists(NS));
}

/// A CRD whose stored version `v1` is not served, `v1beta1` is.
fn crd_stored_unserved() -> String {
    crd(None).replace(
        "[{name: v1, served: true, storage: true}]",
        "[{name: v1, served: false, storage: true}, {name: v1beta1, served: true, storage: false}]",
    )
}

/// Instances are found in whatever version is served.
#[tokio::test]
async fn instances_are_found_when_the_stored_version_is_not_served() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    apply(&kube, "a", &crd_stored_unserved(), false).await;
    let text = widget("users", "other", Some("keep")).replace("/v1\n", "/v1beta1\n");
    kube.apply(
        parse_manifests(&text, "u").unwrap(),
        &kiti_kube::ApplyOptions::default(),
    )
    .await
    .unwrap();
    let why = "holds example.com/v1beta1 Widget other/users (helm.sh/resource-policy: keep)";
    assert_eq!(
        kept(&remove(&kube, "a", false).await),
        [("CustomResourceDefinition", why)]
    );
    assert!(api.exists(CRD) && api.exists(&USERS.replace("/v1/", "/v1beta1/")));
}

/// Not knowing the instances of a CRD is not the same as it having none.
#[tokio::test]
async fn a_crd_whose_instances_cannot_be_read_stops_the_removal() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    let set = format!("{NAMESPACE}{CONFIG}{}", crd(None));
    apply(&kube, "a", &set, false).await;
    api.hide_kind("Widget");
    // A new client: nothing cached.
    let err = try_remove(&api.client().await, "a").await.unwrap_err();
    assert!(err.contains("`widgets.example.com`"), "{err}");
    assert_eq!(api.deleted(), Vec::<String>::new());
}

/// A kept CRD that is no member any more still has its instances in the
/// namespace that goes deleted first, and only those.
#[tokio::test]
async fn instances_of_a_forgotten_crd_go_before_their_namespace() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    let set = format!("{NAMESPACE}{CONFIG}");
    apply(&kube, "a", &format!("{set}{}", crd(Some("keep"))), false).await;
    let text = widget("runtime", "demo", None) + &widget("users", "other", None);
    let made = parse_manifests(&text, "u").unwrap();
    kube.apply(made, &kiti_kube::ApplyOptions::default())
        .await
        .unwrap();
    apply(&kube, "a", &set, false).await;
    let results = remove(&kube, "a", false).await;
    assert_eq!(kept(&results), []);
    let runtime = MEMBER.replace("member", "runtime");
    // The record goes last.
    assert_eq!(api.deleted()[..3], [runtime.as_str(), CM, NS]);
    assert!(api.exists(CRD) && api.exists(USERS));
}

/// A set with its own aggregated API can be removed after an interruption
/// that left the `APIService` without its backend.
#[tokio::test]
async fn the_sets_own_api_may_be_down() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    let service = "apiVersion: apiregistration.k8s.io/v1\nkind: APIService\n\
                   metadata: {name: v1.things.example.com}\n---\n";
    apply(&kube, "a", &format!("{NAMESPACE}{CONFIG}{service}"), false).await;
    api.list_error(
        "/apis/things.example.com/v1/namespaces/demo/things",
        Some(500),
    );
    assert_eq!(kept(&try_remove(&kube, "a").await.unwrap()), []);
    assert!(!api.exists(NS));
}

/// The client retries a 503 for minutes; the check does not wait for that,
/// and can be cancelled.
#[tokio::test]
async fn an_unavailable_api_does_not_stall_the_removal() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    apply(&kube, "a", &format!("{NAMESPACE}{CONFIG}"), false).await;
    api.list_error(ACCOUNTS, Some(503));
    let a = Inventory::new("a").unwrap();
    let remove = async |wait| {
        let opts = DeleteOptions {
            wait,
            ..DeleteOptions::default()
        };
        tokio::time::timeout(Duration::from_secs(5), kube.delete_set(&a, &opts))
            .await
            .expect("no stall")
            .unwrap_err()
    };
    let err = remove(WaitOptions::with_timeout(Duration::from_millis(300))).await;
    assert!(matches!(err, KubeError::NamespaceCheck { .. }), "{err}");

    let token = CancellationToken::new();
    let cancel = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        cancel.cancel();
    });
    let err = remove(WaitOptions::default().cancel_on(token)).await;
    assert!(matches!(err, KubeError::Cancelled { .. }), "{err}");
    assert_eq!(api.deleted(), Vec::<String>::new());
}

/// Deleting a set takes a while: what a namespace or CRD holds counts when
/// its turn comes. If that cannot be read any more, the removal goes on.
#[tokio::test]
async fn objects_made_during_the_removal_are_kept() {
    for readable in [true, false] {
        let api = FakeApi::start().await;
        let kube = api.client().await;
        let set = format!("{NAMESPACE}{CONFIG}{}", crd(None));
        apply(&kube, "a", &set, false).await;
        api.linger(CM);
        let opts = DeleteOptions {
            wait: WaitOptions {
                poll_interval: Duration::from_millis(10),
                ..WaitOptions::default()
            },
            ..DeleteOptions::default()
        };
        let a = Inventory::new("a").unwrap();
        let meanwhile = async {
            while api.deleted().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            if readable {
                let text = pvc(Some("keep")) + &widget("users", "other", Some("keep"));
                let made = parse_manifests(&text, "u").unwrap();
                kube.apply(made, &kiti_kube::ApplyOptions::default())
                    .await
                    .unwrap();
            } else {
                api.list_error(ACCOUNTS, Some(403));
                api.list_error("/apis/example.com/v1/widgets", Some(403));
            }
            api.release(CM);
        };
        let (results, ()) = tokio::join!(kube.delete_set(&a, &opts), meanwhile);
        let results = results.unwrap();
        let kinds: Vec<_> = kept(&results).into_iter().map(|(k, _)| k).collect();
        if readable {
            assert_eq!(kinds, ["CustomResourceDefinition", "Namespace"]);
            assert!(api.exists(PVC) && api.exists(USERS));
        } else {
            assert_eq!(kinds, Vec::<&str>::new());
            assert!(!api.exists(NS) && !api.exists(CRD));
        }
    }
}

/// A CRD the server never accepted has no instances.
#[tokio::test]
async fn a_crd_never_established_can_be_removed() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    let refused = serde_json::json!({"conditions": [
        {"type": "NamesAccepted", "status": "False", "reason": "MultipleNamesNotAllowed"},
        {"type": "Established", "status": "False"},
    ]});
    api.status_on_create(CRD, refused);
    api.hide_kind("Widget");
    let set = parse_manifests(&crd(None), "t").unwrap();
    let a = Inventory::new("a").unwrap();
    kube.apply_set(&a, set, &ApplySetOptions::default())
        .await
        .unwrap_err();
    try_remove(&kube, "a").await.unwrap();
    assert!(!api.exists(CRD));
}

/// Another owner's objects of the kind a refused CRD names are read in the
/// version their own CRD serves.
#[tokio::test]
async fn a_refused_crd_does_not_hide_kept_objects() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    apply(&kube, "a", NAMESPACE, false).await;
    let theirs = format!("{}{}", crd(None), widget("member", "demo", Some("keep")));
    apply(&kube, "b", &theirs, false).await;

    let refused = serde_json::json!({"conditions": [
        {"type": "NamesAccepted", "status": "False", "reason": "MultipleNamesNotAllowed"},
        {"type": "Established", "status": "False"},
    ]});
    api.status_on_create(&CRD.replace("widgets", "gadgets"), refused);
    let ours = crd(None)
        .replace("widgets", "gadgets")
        .replace("name: v1,", "name: v2,");
    let set = parse_manifests(&format!("{NAMESPACE}{ours}"), "t").unwrap();
    kube.apply_set(
        &Inventory::new("a").unwrap(),
        set,
        &ApplySetOptions::default(),
    )
    .await
    .unwrap_err();
    try_remove(&kube, "a").await.unwrap();
    assert!(api.exists(NS) && api.exists(MEMBER));
}

/// Instances of a CRD that stays only matter in the namespaces that go.
#[tokio::test]
async fn a_kept_crd_needs_no_list_of_all_instances() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    let set = format!("{NAMESPACE}{}", crd(Some("keep")));
    apply(&kube, "a", &set, false).await;
    api.list_error("/apis/example.com/v1/widgets", Some(403));
    try_remove(&kube, "a").await.unwrap();
    assert!(api.exists(CRD) && !api.exists(NS));
}

/// An interrupted removal may have deleted the backend that converts
/// between the versions of the set's CRDs: only the stored one needs none.
#[tokio::test]
async fn the_sets_custom_resources_are_read_as_stored() {
    let api = FakeApi::start().await;
    let kube = api.client().await;
    let both = crd(None).replace(
        "[{name: v1, served: true, storage: true}]",
        "[{name: v1, served: true, storage: false}, {name: v1beta1, served: true, storage: true}]",
    );
    let set = format!("{NAMESPACE}{CONFIG}{both}");
    apply(&kube, "a", &set, false).await;
    api.list_error("/apis/example.com/v1/namespaces/demo/widgets", Some(500));
    api.list_error("/apis/example.com/v1/widgets", Some(500));
    try_remove(&kube, "a").await.unwrap();
    assert!(!api.exists(NS) && !api.exists(CRD));
}

/// Many objects over a slow link take longer than the limit, which is for
/// one page of a list; every page is read.
#[tokio::test]
async fn long_lists_are_read_in_pages() {
    for (kind, holder, api_version, collection) in [
        (
            "ConfigMap",
            "Namespace",
            "v1",
            "/api/v1/namespaces/demo/configmaps",
        ),
        (
            "Widget",
            "CustomResourceDefinition",
            "example.com/v1",
            "/apis/example.com/v1/namespaces/other/widgets",
        ),
    ] {
        let api = FakeApi::start().await;
        let kube = api.client().await;
        apply(&kube, "a", &format!("{NAMESPACE}{}", crd(None)), false).await;
        for i in 0..2000 {
            let name = format!("o{i:04}");
            let keep = if i == 1999 { "keep" } else { "" };
            api.insert(
                &format!("{collection}/{name}"),
                serde_json::json!({"apiVersion": api_version, "kind": kind, "metadata": {
                    "name": name, "namespace": collection.split('/').nth_back(1),
                    "annotations": {"helm.sh/resource-policy": keep}}}),
            );
        }
        api.list_delay(Duration::from_micros(400));
        let opts = DeleteOptions {
            dry_run: true,
            wait: WaitOptions::with_timeout(Duration::from_millis(600)),
            ..DeleteOptions::default()
        };
        let a = Inventory::new("a").unwrap();
        let results = kube.delete_set(&a, &opts).await.unwrap();
        let kinds: Vec<_> = kept(&results).into_iter().map(|(k, _)| k).collect();
        assert_eq!(kinds, [holder]);
    }
}

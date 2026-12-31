// SPDX-License-Identifier: Apache-2.0
//! Dry runs against an in-memory API server.

use super::hook_tests::fake_api::FakeApi;
use super::*;
use kiti_kube::ApplySetOptions;

const PVC: &str = "/api/v1/namespaces/apps/persistentvolumeclaims/data";
const OLD: &str = "/api/v1/namespaces/apps/configmaps/old";

const CLAIM: &str = "---\napiVersion: v1\nkind: PersistentVolumeClaim\nmetadata:\n  name: data\n  \
                     annotations: {helm.sh/resource-policy: keep}\n";

pub(super) fn config_map(name: &str, value: &str) -> String {
    format!(
        "---\napiVersion: v1\nkind: ConfigMap\nmetadata: {{name: {name}}}\ndata: {{k: {value}}}\n"
    )
}

/// A kit of the services `app` and `web`, both in namespace `apps`.
pub(super) fn kit(
    api: &FakeApi,
    dir: &std::path::Path,
    selected: &str,
    app: &str,
    web: &str,
) -> LoadedKit {
    let write = |path: &str, text: &str| {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(".kiti/run/kubeconfig", &api.kubeconfig());
    write("app.yaml", app);
    write("web.yaml", web);
    write(
        "catalog.yaml",
        "apiVersion: kiti.dev/v1alpha1\nkind: ServiceCatalog\nmetadata: {name: t}\nspec:\n  services:\n    - {name: app, version: '0.1.0', namespace: apps, manifests: {path: app.yaml}}\n    - {name: web, version: '0.1.0', namespace: apps, manifests: {path: web.yaml}}\n",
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

fn names(refs: &Value) -> Vec<String> {
    refs.as_array()
        .unwrap()
        .iter()
        .map(|r| {
            format!(
                "{}/{}",
                r["kind"].as_str().unwrap(),
                r["name"].as_str().unwrap()
            )
        })
        .collect()
}

/// Every write of a dry run is a server-side dry run of an apply.
fn assert_dry(api: &FakeApi, since: usize) {
    for (method, path, query) in &api.writes()[since..] {
        assert!(
            method == "PATCH" && query.contains("dryRun=All"),
            "{method} {path}?{query}"
        );
    }
}

pub(super) async fn preview(api: &FakeApi, loaded: &LoadedKit) -> Value {
    let before = api.writes().len();
    let r = deploy(loaded, true, None).await.unwrap();
    assert_dry(api, before);
    serde_json::to_value(r).unwrap()
}

#[tokio::test]
async fn a_dry_run_names_what_a_deploy_would_create_change_and_prune() {
    let api = FakeApi::start().await;
    api.status_on_create(PVC, json!({"phase": "Bound"}));
    let d = tempfile::tempdir().unwrap();
    let web = config_map("web", "a");

    // A fresh cluster: the namespace is not there to check the objects in.
    let app = config_map("old", "a") + &config_map("same", "a");
    let loaded = kit(&api, d.path(), "[{name: app}]", &app, &web);
    let r = preview(&api, &loaded).await;
    let changes = &r["deployed"][0]["changes"];
    assert_eq!(names(&changes["create"]), ["Namespace/apps"]);
    assert_eq!(changes["unchecked"].as_array().unwrap().len(), 2, "{r}");
    assert_eq!(changes["prune"], json!([]));

    deploy(&loaded, false, None).await.unwrap();
    let app = config_map("new", "a") + &config_map("same", "a") + CLAIM;
    let loaded = kit(&api, d.path(), "[{name: app}]", &app, &web);
    let r = preview(&api, &loaded).await;
    let changes = &r["deployed"][0]["changes"];
    let mut create = names(&changes["create"]);
    create.sort();
    assert_eq!(create, ["ConfigMap/new", "PersistentVolumeClaim/data"]);
    assert_eq!(changes["configure"], json!([]));
    assert_eq!(names(&changes["prune"]), ["ConfigMap/old"]);
    assert_eq!(r["deployed"][0]["unchanged"], 2);
    assert!(api.exists(OLD));
}

#[tokio::test]
async fn a_dry_run_names_what_a_removal_would_delete_and_keep() {
    let api = FakeApi::start().await;
    api.status_on_create(PVC, json!({"phase": "Bound"}));
    let d = tempfile::tempdir().unwrap();
    let app = config_map("old", "a") + CLAIM;
    let web = config_map("web", "a");
    let loaded = kit(&api, d.path(), "[{name: app}]", &app, &web);
    deploy(&loaded, false, None).await.unwrap();

    let loaded = kit(&api, d.path(), "[]", &app, &web);
    let r = preview(&api, &loaded).await;
    assert_eq!(r["removed"], json!(["app"]));
    assert_eq!(names(&r["removals"][0]["delete"]), ["ConfigMap/old"]);
    assert_eq!(r["kept"]["app"].as_array().unwrap().len(), 2, "{r}");

    // And that is what happens.
    deploy(&loaded, false, None).await.unwrap();
    assert!(!api.exists(OLD) && api.exists(PVC));
}

/// `web` takes over the namespace `app` brought, and one of its objects: a
/// deploy keeps them when it removes `app`.
#[tokio::test]
async fn a_dry_run_knows_what_another_service_adopts() {
    let api = FakeApi::start().await;
    let d = tempfile::tempdir().unwrap();
    let app = config_map("old", "a") + &config_map("shared", "a");
    let web = config_map("web", "a") + &config_map("shared", "a");
    let loaded = kit(&api, d.path(), "[{name: app}]", &app, &web);
    deploy(&loaded, false, None).await.unwrap();

    let loaded = kit(&api, d.path(), "[{name: web}]", &app, &web);
    let r = preview(&api, &loaded).await;
    assert_eq!(names(&r["removals"][0]["delete"]), ["ConfigMap/old"], "{r}");
    assert_eq!(r["kept"]["app"].as_array().unwrap().len(), 2, "{r}");

    let real = deploy(&loaded, false, None).await.unwrap();
    let real = serde_json::to_value(real).unwrap();
    assert_eq!(real["kept"], r["kept"]);
    assert_eq!(real.get("removals"), None);
}

/// Every file below `dir` with its content.
fn files(dir: &std::path::Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(files(&path));
        } else {
            let data = std::fs::read(&path).unwrap();
            out.insert(path, data);
        }
    }
    out
}

/// Custom resources made at runtime go with their CRD: they are named too.
/// An extension set the kit no longer has is listed like a service, and
/// nothing in the workspace changes.
#[tokio::test]
async fn a_dry_run_names_custom_resources_and_extension_sets() {
    const CRD: &str = "---\napiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\n\
        metadata: {name: widgets.example.com}\nspec:\n  group: example.com\n  scope: Namespaced\n  \
        names: {plural: widgets, singular: widget, kind: Widget}\n  \
        versions: [{name: v1, served: true, storage: true}]\n";
    let api = FakeApi::start().await;
    let d = tempfile::tempdir().unwrap();
    let web = config_map("web", "a");
    let loaded = kit(&api, d.path(), "[{name: app}]", CRD, &web);
    deploy(&loaded, false, None).await.unwrap();
    let client = Arc::new(api.client().await);
    api.insert(
        "/apis/example.com/v1/namespaces/apps/widgets/mine",
        json!({"apiVersion": "example.com/v1", "kind": "Widget",
               "metadata": {"name": "mine", "namespace": "apps"}}),
    );
    let set = kiti_extensions::ObjectSet {
        name: "gpu",
        after: vec!["app"],
        objects: vec![json!({"apiVersion": "example.com/v1", "kind": "Widget",
                             "metadata": {"name": "gpu", "namespace": "apps"}})],
    };
    extensions::apply_set(&client, &set, "apps", &DeployOptions::default())
        .await
        .unwrap();

    let loaded = kit(&api, d.path(), "[]", CRD, &web);
    let before = files(d.path());
    let r = preview(&api, &loaded).await;
    assert_eq!(files(d.path()), before);
    assert_eq!(r["removed"], json!(["ext-gpu", "app"]));
    assert_eq!(names(&r["removals"][0]["delete"]), ["Widget/gpu"]);
    // `gpu` went with its set already.
    assert_eq!(
        names(&r["removals"][1]["delete"]),
        [
            "Widget/mine",
            "CustomResourceDefinition/widgets.example.com",
            "Namespace/apps"
        ],
    );
}

/// The objects of an extension whose CRD is not there yet cannot be checked.
#[tokio::test]
async fn a_dry_run_lists_extension_objects_it_cannot_check() {
    let api = FakeApi::start().await;
    let set = kiti_extensions::ObjectSet {
        name: "gpu",
        after: Vec::new(),
        objects: vec![json!({"apiVersion": "example.com/v1", "kind": "Widget",
                             "metadata": {"name": "w"}})],
    };
    let opts = DeployOptions {
        dry_run: true,
        ..DeployOptions::default()
    };
    let r = extensions::apply_set(&api.client().await, &set, "apps", &opts)
        .await
        .unwrap();
    let changes = r.changes.unwrap();
    assert_eq!(changes.unchecked[0].object.name, "w");
    assert!(changes.prune.is_empty() && changes.create.is_empty());
    assert!(api.writes().is_empty());
}

fn objects(yaml: &str) -> Vec<kiti_kube::DynamicObject> {
    kiti_kube::parse_manifests(yaml, "test").unwrap()
}

/// A CRD of `Widget` serving `versions`.
fn widget_crd(versions: &[&str]) -> String {
    let versions: Vec<String> = versions
        .iter()
        .map(|v| format!("{{name: {v}, served: true, storage: {}}}", *v == "v1beta1"))
        .collect();
    format!(
        "---\napiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\n\
         metadata: {{name: widgets.example.com}}\nspec:\n  group: example.com\n  \
         scope: Namespaced\n  names: {{plural: widgets, singular: widget, kind: Widget}}\n  \
         versions: [{}]\n",
        versions.join(", ")
    )
}

fn set_options(namespace: &str, dry_run: bool) -> ApplySetOptions {
    ApplySetOptions {
        apply: ApplyOptions {
            dry_run,
            default_namespace: Some(namespace.to_owned()),
            ..ApplyOptions::default()
        },
        prune: true,
        ..ApplySetOptions::default()
    }
}

fn pruned(r: &kiti_kube::ApplySetReport) -> Vec<String> {
    r.pruned.iter().map(|p| p.object.to_string()).collect()
}

/// A custom resource moves to another namespace while its CRD gains the
/// version it is now written in, which a dry run cannot check: the one left
/// behind is deleted all the same.
#[tokio::test]
async fn a_dry_run_names_a_custom_resource_left_in_another_namespace() {
    let api = FakeApi::start().await;
    let client = api.client().await;
    let inv = Inventory::new("s").unwrap();
    let widget = |v: &str| {
        format!("---\napiVersion: example.com/{v}\nkind: Widget\nmetadata: {{name: member}}\n")
    };
    let old = widget_crd(&["v1beta1"]) + &widget("v1beta1");
    client
        .apply_set(&inv, objects(&old), &set_options("demo", false))
        .await
        .unwrap();

    let new = widget_crd(&["v1beta1", "v1"]) + &widget("v1");
    let dry = client
        .apply_set(&inv, objects(&new), &set_options("next", true))
        .await
        .unwrap();
    assert_eq!(pruned(&dry), ["example.com/v1beta1 Widget demo/member"]);
    // In the same namespace it is the same object.
    let same = client
        .apply_set(&inv, objects(&new), &set_options("demo", true))
        .await
        .unwrap();
    assert!(same.pruned.is_empty(), "{:?}", same.pruned);
}

/// A set drops a namespace and takes over a CRD: the custom resources of
/// that CRD in the namespace are deleted by the set's own prune.
#[tokio::test]
async fn a_dry_run_counts_what_the_set_itself_takes_over() {
    const CRD_PATH: &str =
        "/apis/apiextensions.k8s.io/v1/customresourcedefinitions/widgets.example.com";
    let api = FakeApi::start().await;
    let client = api.client().await;
    let inv = Inventory::new("s").unwrap();
    let crd = widget_crd(&["v1beta1"]);
    client
        .apply_set(
            &Inventory::new("other").unwrap(),
            objects(&crd),
            &set_options("demo", false),
        )
        .await
        .unwrap();
    let ns = "apiVersion: v1\nkind: Namespace\nmetadata: {name: demo}\n";
    client
        .apply_set(&inv, objects(ns), &set_options("demo", false))
        .await
        .unwrap();
    api.insert(
        "/apis/example.com/v1beta1/namespaces/demo/widgets/runtime",
        json!({"apiVersion": "example.com/v1beta1", "kind": "Widget",
               "metadata": {"name": "runtime", "namespace": "demo"}}),
    );
    let expected_prune = [
        "example.com/v1beta1 Widget demo/runtime",
        "v1 Namespace demo",
    ];

    // Another set's until this very apply.
    let dry = client
        .apply_set(&inv, objects(&crd), &set_options("next", true))
        .await
        .unwrap();
    assert_eq!(pruned(&dry), expected_prune);

    // This set's in the cluster, another's as far as the preview had got.
    client
        .apply(objects(&crd), &ApplyOptions::default())
        .await
        .unwrap();
    let mut live = objects(&crd).remove(0);
    kiti_kube::set_labels(&mut live, Some("s"));
    api.insert(CRD_PATH, {
        let mut v = serde_json::to_value(live).unwrap();
        v["status"] = json!({"conditions": [{"type": "Established", "status": "True"}]});
        v
    });
    let mut opts = set_options("next", true);
    let r = ObjectRef::new(
        "apiextensions.k8s.io/v1",
        "CustomResourceDefinition",
        None,
        "widgets.example.com",
    );
    opts.delete.expected.applied(&r, "other");
    let dry = client.apply_set(&inv, objects(&crd), &opts).await.unwrap();
    assert_eq!(pruned(&dry), expected_prune);
}

/// Extension objects are only left unchecked for a CRD or namespace that is
/// missing or that this deploy changes; any other refusal fails the dry run,
/// at once.
#[tokio::test]
async fn a_dry_run_fails_on_a_refused_extension_object() {
    const WIDGET: &str = "/apis/example.com/v1beta1/namespaces/apps/widgets/w";
    let api = FakeApi::start().await;
    let client = api.client().await;
    let crd = objects(&widget_crd(&["v1beta1"]));
    let ns = namespace_object("apps");
    client
        .apply(vec![ns, crd[0].clone()], &ApplyOptions::default())
        .await
        .unwrap();
    let set = |version: &str| kiti_extensions::ObjectSet {
        name: "gpu",
        after: Vec::new(),
        objects: vec![
            json!({"apiVersion": format!("example.com/{version}"), "kind": "Widget",
                             "metadata": {"name": "w"}}),
        ],
    };
    let mut opts = DeployOptions {
        dry_run: true,
        ..DeployOptions::default()
    };
    api.patch_error(WIDGET, 403);
    for version in ["v1beta1", "v2"] {
        let set = set(version);
        let run = extensions::apply_set(&client, &set, "apps", &opts);
        let r = tokio::time::timeout(std::time::Duration::from_secs(2), run)
            .await
            .expect("a dry run does not retry");
        assert!(r.is_err(), "{version}: {r:?}");
    }

    // The CRD is one this deploy changes.
    let changed = ObjectRef::from_object(&crd[0]).unwrap();
    opts.planned.add(&crd, &[changed]);
    for version in ["v1beta1", "v2"] {
        let r = extensions::apply_set(&client, &set(version), "apps", &opts)
            .await
            .unwrap();
        assert_eq!(r.changes.unwrap().unchecked.len(), 1, "{version}");
    }
}

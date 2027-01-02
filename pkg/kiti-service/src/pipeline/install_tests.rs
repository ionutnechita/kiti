// SPDX-License-Identifier: Apache-2.0
//! Installations that fail or are interrupted, and the deploys after them.

use super::hook_tests::fake_api::FakeApi;
use super::*;
use std::time::Duration;

const RECORD: &str = "/api/v1/namespaces/kube-system/configmaps/kiti-inventory-svc-app";
const NS: &str = "/api/v1/namespaces/apps";
const PVC: &str = "/api/v1/namespaces/apps/persistentvolumeclaims/data";
const CM: &str = "/api/v1/namespaces/apps/configmaps/cfg";

fn job(name: &str) -> String {
    format!("/apis/batch/v1/namespaces/apps/jobs/{name}")
}

/// A hook Job manifest.
fn hook(name: &str, events: &str, weight: i64, policy: &str) -> String {
    format!(
        "---\napiVersion: batch/v1\nkind: Job\nmetadata:\n  name: {name}\n  annotations:\n    \
         helm.sh/hook: {events}\n    helm.sh/hook-weight: \"{weight}\"\n    \
         helm.sh/hook-delete-policy: {policy}\n"
    )
}

/// A claim (ready once bound), a `ConfigMap` and an admission webhook
/// configuration, with hooks for one phase each.
fn templates() -> String {
    let mut text = String::from(
        "apiVersion: v1\nkind: PersistentVolumeClaim\nmetadata: {name: data}\n\
         ---\napiVersion: v1\nkind: ConfigMap\nmetadata: {name: cfg}\n\
         ---\napiVersion: admissionregistration.k8s.io/v1\nkind: ValidatingWebhookConfiguration\n\
         metadata: {name: app}\n",
    );
    for event in ["pre-install", "post-install", "pre-upgrade", "post-upgrade"] {
        text += &hook(event, event, 0, "before-hook-creation");
    }
    text
}

/// A kit whose service `app` is a chart with `templates`.
fn kit(api: &FakeApi, dir: &std::path::Path, selected: &str, templates: &str) -> LoadedKit {
    let write = |path: &str, text: &str| {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    for name in [
        "pre-install",
        "post-install",
        "pre-upgrade",
        "post-upgrade",
        "first",
        "kept",
    ] {
        api.status_on_create(&job(name), complete());
    }
    write(".kiti/run/kubeconfig", &api.kubeconfig());
    write(
        "app/Chart.yaml",
        "apiVersion: v2\nname: app\nversion: 0.1.0\n",
    );
    write("app/templates/all.yaml", templates);
    write(
        "catalog.yaml",
        "apiVersion: kiti.dev/v1alpha1\nkind: ServiceCatalog\nmetadata: {name: t}\nspec:\n  services:\n    - {name: app, version: '0.1.0', namespace: apps, timeout: 1s, chart: {path: app}}\n",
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

const SELECTED: &str = "[{name: app}]";

fn complete() -> Value {
    json!({"conditions": [{"type": "Complete", "status": "True"}]})
}

/// The claim is bound at last.
fn bind(api: &FakeApi) {
    let mut pvc = api.object(PVC);
    pvc["status"] = json!({"phase": "Bound"});
    api.insert(PVC, pvc);
}

/// Hook Jobs applied since the `since`th write, in order.
fn hooks_run(api: &FakeApi, since: usize) -> Vec<String> {
    let prefix = job("");
    api.writes()[since..]
        .iter()
        .filter(|(method, _, _)| method == "PATCH")
        .filter_map(|(_, path, _)| path.strip_prefix(&prefix).map(str::to_owned))
        .collect()
}

/// How many times `path` was applied since the `since`th write.
fn applied(api: &FakeApi, since: usize, path: &str) -> usize {
    api.writes()[since..]
        .iter()
        .filter(|(method, p, _)| method == "PATCH" && p == path)
        .count()
}

/// What `kiti service list` says about `app`: installed, incomplete.
async fn listed(loaded: &LoadedKit) -> (Value, Value) {
    let listings = list(loaded).await.unwrap();
    let app = listings.iter().find(|s| s.name == "app").unwrap();
    let app = serde_json::to_value(app).unwrap();
    (app["installed"].clone(), app["incomplete"].clone())
}

/// The rerun of a first deploy that failed is still the installation:
/// install hooks run, and the objects pass through the new webhooks. A
/// deploy after that is an upgrade.
#[tokio::test]
async fn a_failed_first_deploy_is_repeated_as_an_install() {
    let api = FakeApi::start().await;
    let d = tempfile::tempdir().unwrap();
    let loaded = kit(&api, d.path(), SELECTED, &templates());
    assert_eq!(listed(&loaded).await, (json!(false), json!(false)));
    let err = deploy(&loaded, false, None).await.unwrap_err();
    assert!(err.to_string().contains("not ready"), "{err}");
    assert_eq!(hooks_run(&api, 0), ["pre-install"]);
    assert_eq!(listed(&loaded).await, (json!(true), json!(true)));

    bind(&api);
    let since = api.writes().len();
    deploy(&loaded, false, None).await.unwrap();
    assert_eq!(hooks_run(&api, since), ["pre-install", "post-install"]);
    assert_eq!(applied(&api, since, CM), 2, "not through the webhooks");
    assert_eq!(listed(&loaded).await, (json!(true), json!(false)));

    let since = api.writes().len();
    deploy(&loaded, false, None).await.unwrap();
    assert_eq!(hooks_run(&api, since), ["pre-upgrade", "post-upgrade"]);
    assert_eq!(applied(&api, since, CM), 1);
}

/// An installation is finished after its post-install hooks and the pass
/// through its webhooks, not before.
#[tokio::test]
async fn an_install_is_finished_at_its_very_end() {
    let api = FakeApi::start().await;
    api.status_on_create(PVC, json!({"phase": "Bound"}));
    let d = tempfile::tempdir().unwrap();
    let text = templates()
        + &hook("first", "post-install", 1, "before-hook-creation")
        + &hook("kept", "post-install", 2, "hook-failed")
        + &hook("last", "post-install", 3, "before-hook-creation");
    let loaded = kit(&api, d.path(), SELECTED, &text);
    let failed = json!({"conditions": [{"type": "Failed", "status": "True"}]});
    api.status_on_create(&job("last"), failed);
    deploy(&loaded, false, None).await.unwrap_err();
    assert_eq!(listed(&loaded).await, (json!(true), json!(true)));

    // Hooks run again as their policies say: `kept`, which has none that
    // deletes it, is complete already.
    api.status_on_create(&job("last"), complete());
    let (since, deleted) = (api.writes().len(), api.deleted().len());
    deploy(&loaded, false, None).await.unwrap();
    assert_eq!(
        hooks_run(&api, since),
        ["pre-install", "post-install", "first", "kept", "last"]
    );
    assert_eq!(
        api.deleted()[deleted..],
        ["pre-install", "post-install", "first", "last"].map(job)
    );
    assert_eq!(listed(&loaded).await, (json!(true), json!(false)));

    // Killed in the pass through the webhooks.
    remove(&loaded, "app").await.unwrap();
    let since = api.writes().len();
    api.hang_after(CM, 1);
    let second_pass = async {
        while applied(&api, since, CM) < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::select! {
        r = deploy(&loaded, false, None) => panic!("{r:?}"),
        () = second_pass => {}
    }
    api.recover();
    let since = api.writes().len();
    deploy(&loaded, false, None).await.unwrap();
    assert!(hooks_run(&api, since).contains(&"post-install".to_owned()));
    assert_eq!(applied(&api, since, CM), 2);
}

/// An upgrade that fails, or is killed, is repeated as an upgrade. So is
/// the deploy of a service kiti 0.1.0 installed, whose record has no mark.
#[tokio::test]
async fn an_interrupted_upgrade_stays_one() {
    let api = FakeApi::start().await;
    api.status_on_create(PVC, json!({"phase": "Bound"}));
    let d = tempfile::tempdir().unwrap();
    let loaded = kit(&api, d.path(), SELECTED, &templates());
    deploy(&loaded, false, None).await.unwrap();
    let mut record = api.object(RECORD);
    let annotations = record["metadata"].as_object_mut().unwrap();
    let annotations = annotations.remove("annotations").unwrap();
    assert!(annotations.get("kiti.dev/incomplete").is_none());
    api.insert(RECORD, record);

    let next = templates() + "---\napiVersion: v1\nkind: ConfigMap\nmetadata: {name: new}\n";
    let next = next.replace("name: cfg", "name: cfg2");
    let loaded = kit(&api, d.path(), SELECTED, &next);
    let new = format!("{NS}/configmaps/new");
    api.hang(&new);
    api.killed_at(&new, Box::pin(deploy(&loaded, false, None)))
        .await;
    assert!(api.exists(CM));
    assert_eq!(listed(&loaded).await, (json!(true), json!(false)));

    api.recover();
    let since = api.writes().len();
    deploy(&loaded, false, None).await.unwrap();
    assert_eq!(hooks_run(&api, since), ["pre-upgrade", "post-upgrade"]);
    assert!(!api.exists(CM), "not pruned");
}

/// Killed during the first deploy: `service remove`, and deselecting the
/// service, find what it created.
#[tokio::test]
async fn a_killed_first_deploy_can_be_removed() {
    for deselect in [false, true] {
        let api = FakeApi::start().await;
        let d = tempfile::tempdir().unwrap();
        let loaded = kit(&api, d.path(), SELECTED, &templates());
        api.hang(CM);
        api.killed_at(CM, Box::pin(deploy(&loaded, false, None)))
            .await;
        api.recover();
        if deselect {
            let loaded = kit(&api, d.path(), "[]", &templates());
            let dry = deploy(&loaded, true, None).await.unwrap();
            assert_eq!(dry.removed, ["app"]);
            let r = deploy(&loaded, false, None).await.unwrap();
            assert_eq!(r.removed, ["app"]);
        } else {
            assert!(remove(&loaded, "app").await.unwrap().is_some());
        }
        for path in [CM, PVC, NS, RECORD] {
            assert!(!api.exists(path), "{path}");
        }
    }
}

/// A dry run neither finishes an installation nor starts one.
#[tokio::test]
async fn a_dry_run_leaves_the_record_alone() {
    let api = FakeApi::start().await;
    let d = tempfile::tempdir().unwrap();
    let loaded = kit(&api, d.path(), SELECTED, &templates());
    deploy(&loaded, true, None).await.unwrap();
    assert!(!api.exists(RECORD));
    deploy(&loaded, false, None).await.unwrap_err();
    let record = api.object(RECORD);
    bind(&api);
    deploy(&loaded, true, None).await.unwrap();
    assert_eq!(api.object(RECORD), record);
}

/// Certificates are applied before the rest: they are recorded by then.
#[tokio::test]
async fn certificates_are_recorded_before_they_are_applied() {
    let api = FakeApi::start().await;
    api.insert(
        "/apis/apiextensions.k8s.io/v1/customresourcedefinitions/certificates.cert-manager.io",
        json!({"apiVersion": "apiextensions.k8s.io/v1", "kind": "CustomResourceDefinition",
               "metadata": {"name": "certificates.cert-manager.io"},
               "spec": {"group": "cert-manager.io", "scope": "Namespaced",
                        "names": {"plural": "certificates", "singular": "certificate", "kind": "Certificate"},
                        "versions": [{"name": "v1", "served": true, "storage": true}]},
               "status": {"conditions": [{"type": "Established", "status": "True"}]}}),
    );
    let d = tempfile::tempdir().unwrap();
    let loaded = kit(&api, d.path(), SELECTED, &templates());
    let mut svc = selected(&loaded).unwrap().remove(0);
    svc.tls = serde_json::from_value(json!([{"secretName": "web-tls", "dnsNames": ["a.example"]}]))
        .unwrap();
    let client = api.client().await;
    let cert = "/apis/cert-manager.io/v1/namespaces/apps/certificates/web-tls";
    api.hang(cert);
    let opts = DeployOptions::default();
    api.killed_at(
        cert,
        Box::pin(tls::issue_certificates(&client, &svc, &opts, None)),
    )
    .await;
    assert!(remove(&loaded, "app").await.unwrap().is_some());
    assert!(!api.exists(cert));
}

/// Extension sets have no hooks: applying one finishes it.
#[tokio::test]
async fn an_extension_set_is_finished_once_applied() {
    let api = FakeApi::start().await;
    let client = api.client().await;
    let set = kiti_extensions::ObjectSet {
        name: "gpu",
        after: Vec::new(),
        objects: vec![
            json!({"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": "cfg"}}),
        ],
    };
    let opts = DeployOptions::default();
    let record = RECORD.replace("svc-app", "ext-gpu");
    api.hang(CM);
    api.killed_at(
        CM,
        Box::pin(extensions::apply_set(&client, &set, "apps", &opts)),
    )
    .await;
    assert!(api.exists(&record));
    assert!(!api.object(&record)["metadata"]["annotations"].is_null());
    api.recover();
    extensions::apply_set(&client, &set, "apps", &opts)
        .await
        .unwrap();
    assert!(api.object(&record)["metadata"]["annotations"].is_null());
}

/// The CRD of an extension's objects is installed by its operator while
/// kiti retries. What was applied then is not pruned, although its kind
/// turns out to be cluster-scoped.
#[tokio::test]
async fn an_extension_object_served_during_the_retry_stays() {
    let api = FakeApi::start().await;
    let client = api.client().await;
    let set = kiti_extensions::ObjectSet {
        name: "gpu",
        after: Vec::new(),
        objects: vec![json!({"apiVersion": "example.com/v1", "kind": "Gadget",
                             "metadata": {"name": "g"}})],
    };
    let opts = DeployOptions::default();
    let record = RECORD.replace("svc-app", "ext-gpu");
    let operator = async {
        while !api.exists(&record) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // The first attempt is over by the time this is served.
        tokio::time::sleep(Duration::from_secs(1)).await;
        api.insert(
            "/apis/apiextensions.k8s.io/v1/customresourcedefinitions/gadgets.example.com",
            json!({"apiVersion": "apiextensions.k8s.io/v1", "kind": "CustomResourceDefinition",
                   "metadata": {"name": "gadgets.example.com"},
                   "spec": {"group": "example.com", "scope": "Cluster",
                            "names": {"plural": "gadgets", "singular": "gadget", "kind": "Gadget"},
                            "versions": [{"name": "v1", "served": true, "storage": true}]},
                   "status": {"conditions": [{"type": "Established", "status": "True"}]}}),
        );
    };
    let apply = Box::pin(extensions::apply_set(&client, &set, "apps", &opts));
    let (report, ()) = tokio::join!(apply, operator);
    let report = report.unwrap();
    assert_eq!((report.created, report.pruned), (1, 0));
    assert!(api.exists("/apis/example.com/v1/gadgets/g"));
}

/// Names of the `cfg-…` maps there are.
fn revisions(api: &FakeApi) -> Vec<i64> {
    (1..9)
        .filter(|n| api.exists(&format!("{CM}-{n}")))
        .collect()
}

/// `.Release.Revision` counts the deploys that change the service, not every
/// one: repeating a deploy changes nothing.
#[tokio::test]
async fn a_revision_is_a_change() {
    let api = FakeApi::start().await;
    let d = tempfile::tempdir().unwrap();
    let cm = "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: 'cfg-{{ .Release.Revision }}'}\n";
    let claim = "---\napiVersion: v1\nkind: PersistentVolumeClaim\nmetadata: {name: data}\n";
    let first = format!("{cm}{claim}");
    // Repeating a first deploy that failed is the same installation, also
    // after a change.
    let loaded = kit(&api, d.path(), SELECTED, &first);
    deploy(&loaded, false, None).await.unwrap_err();
    bind(&api);
    let loaded = kit(&api, d.path(), SELECTED, &format!("{first}# repaired\n"));
    deploy(&loaded, false, None).await.unwrap();
    assert_eq!(revisions(&api), [1]);
    let r = deploy(&loaded, false, None).await.unwrap();
    assert_eq!((r.deployed[0].created, r.deployed[0].configured), (0, 0));
    assert_eq!(revisions(&api), [1]);

    // The chart, then the values.
    let loaded = kit(&api, d.path(), SELECTED, &first);
    let r = deploy(&loaded, true, None).await.unwrap();
    assert_eq!(
        r.deployed[0].changes.as_ref().unwrap().create[0].name,
        "cfg-2"
    );
    for _ in 0..2 {
        deploy(&loaded, false, None).await.unwrap();
        assert_eq!(revisions(&api), [2]);
    }
    let loaded = kit(&api, d.path(), "[{name: app, values: {a: pass}}]", &first);
    for _ in 0..2 {
        deploy(&loaded, false, None).await.unwrap();
        assert_eq!(revisions(&api), [3]);
    }
    assert!(!api.object(RECORD).to_string().contains("pass"));

    // kiti 0.1.0 recorded none: what it deployed was the first.
    let mut record = api.object(RECORD);
    record["metadata"]["annotations"] = json!({});
    api.insert(RECORD, record);
    deploy(&loaded, false, None).await.unwrap();
    assert_eq!(revisions(&api), [2]);
}

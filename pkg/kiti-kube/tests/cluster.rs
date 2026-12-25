// SPDX-License-Identifier: Apache-2.0
//! Integration tests against a real cluster.
//!
//! Skipped unless `KITI_TEST_KUBECONFIG` points at a kubeconfig of a
//! disposable cluster (e.g. a single-node kind cluster). The tests create and
//! delete the namespaces `kiti-kube-it` and `kiti-kube-it-bad`, and the CRD
//! `widgets.it.kiti.dev`.

use std::{path::PathBuf, time::Duration};

use kiti_kube::{
    ApplyAction, ApplyOptions, ApplySetOptions, DeleteAction, DeleteOptions, Inventory, KubeClient,
    KubeError, ObjectRef, WaitOptions, parse_manifests,
};
use secrecy::ExposeSecret;

fn kubeconfig() -> Option<PathBuf> {
    let path = std::env::var_os("KITI_TEST_KUBECONFIG")?;
    Some(PathBuf::from(path))
}

async fn client() -> Option<KubeClient> {
    let Some(path) = kubeconfig() else {
        eprintln!("KITI_TEST_KUBECONFIG not set; skipping");
        return None;
    };
    Some(KubeClient::from_kubeconfig_file(&path, None).await.unwrap())
}

const NS: &str = "kiti-kube-it";

fn manifests(with_extra: bool, replicas: u32) -> String {
    let mut text = format!(
        r#"
apiVersion: v1
kind: Namespace
metadata:
  name: {NS}
---
apiVersion: example.invalid/v1
kind: List
items: []
---
apiVersion: it.kiti.dev/v1
kind: Widget
metadata:
  name: w1
  namespace: {NS}
spec:
  size: 3
---
apiVersion: apiextensions.k8s.io/v1
kind: CustomResourceDefinition
metadata:
  name: widgets.it.kiti.dev
spec:
  group: it.kiti.dev
  scope: Namespaced
  names: {{plural: widgets, singular: widget, kind: Widget}}
  versions:
    - name: v1
      served: true
      storage: true
      schema:
        openAPIV3Schema:
          type: object
          properties:
            spec:
              type: object
              x-kubernetes-preserve-unknown-fields: true
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: web
  namespace: {NS}
spec:
  replicas: {replicas}
  selector: {{matchLabels: {{app: web}}}}
  template:
    metadata: {{labels: {{app: web}}}}
    spec:
      terminationGracePeriodSeconds: 1
      containers:
        - name: app
          image: docker.io/library/busybox:1.37
          command: ["sh", "-c", "echo hello-from-kiti; exec sleep 3600"]
---
apiVersion: batch/v1
kind: Job
metadata:
  name: once
  namespace: {NS}
spec:
  backoffLimit: 0
  template:
    spec:
      restartPolicy: Never
      containers:
        - name: once
          image: docker.io/library/busybox:1.37
          command: ["sh", "-c", "echo done"]
---
apiVersion: v1
kind: Secret
metadata:
  name: creds
  namespace: {NS}
stringData:
  token: s3cr3t
"#
    );
    if with_extra {
        text.push_str("---\napiVersion: v1\nkind: ConfigMap\n");
        text.push_str("metadata: {name: extra, namespace: kiti-kube-it}\ndata: {a: b}\n");
    }
    text
}

fn refs(report: &kiti_kube::ApplySetReport) -> Vec<ObjectRef> {
    report.applied.iter().map(|a| a.object.clone()).collect()
}

#[tokio::test]
async fn apply_set_lifecycle() {
    let Some(kube) = client().await else { return };
    let version = kube.server_version().await.unwrap();
    eprintln!("server {}", version.git_version);
    kube.wait_nodes_ready(&WaitOptions::with_timeout(Duration::from_mins(2)))
        .await
        .unwrap();

    let inv = Inventory::new("kiti-kube-it").unwrap();
    let opts = ApplySetOptions {
        prune: true,
        ..ApplySetOptions::default()
    };
    let wait = WaitOptions::with_timeout(Duration::from_mins(3));

    // Dry run on an empty cluster: nothing persisted, CR and namespaced objects skipped.
    let dry = ApplySetOptions {
        apply: ApplyOptions {
            dry_run: true,
            ..ApplyOptions::default()
        },
        ..opts.clone()
    };
    let report = kube
        .apply_set(
            &inv,
            parse_manifests(&manifests(true, 1), "it").unwrap(),
            &dry,
        )
        .await
        .unwrap();
    assert!(
        report
            .applied
            .iter()
            .any(|a| matches!(a.action, ApplyAction::DryRunSkipped(_)))
    );
    assert!(kube.inventory_objects(&inv).await.unwrap().is_none());

    // First apply: everything created, in tier order.
    let report = kube
        .apply_set(
            &inv,
            parse_manifests(&manifests(true, 1), "it").unwrap(),
            &opts,
        )
        .await
        .unwrap();
    let kinds: Vec<_> = report
        .applied
        .iter()
        .map(|a| a.object.kind.as_str())
        .collect();
    assert_eq!(kinds[..2], ["Namespace", "CustomResourceDefinition"]);
    assert_eq!(report.applied.len(), 7, "{report:#?}");
    assert!(
        report
            .applied
            .iter()
            .all(|a| a.action == ApplyAction::Created),
        "{report:#?}"
    );
    kube.wait_ready(&refs(&report), &wait).await.unwrap();
    let recorded = kube.inventory_objects(&inv).await.unwrap().unwrap();
    assert_eq!(recorded.len(), 7);

    // Labels are set.
    let web = ObjectRef::new("apps/v1", "Deployment", Some(NS), "web");
    let obj = kube.get(&web).await.unwrap().unwrap();
    let labels = obj.metadata.labels.unwrap();
    assert_eq!(labels["app.kubernetes.io/managed-by"], "kiti");
    assert_eq!(labels["kiti.dev/inventory"], "kiti-kube-it");

    // Re-apply: unchanged.
    let again = kube
        .apply_set(
            &inv,
            parse_manifests(&manifests(true, 1), "it").unwrap(),
            &opts,
        )
        .await
        .unwrap();
    assert!(
        again
            .applied
            .iter()
            .all(|a| a.action == ApplyAction::Unchanged),
        "{again:#?}"
    );
    assert!(again.pruned.is_empty());

    // Dry-run change: reported as configured, not persisted.
    let report = kube
        .apply_set(
            &inv,
            parse_manifests(&manifests(true, 2), "it").unwrap(),
            &dry,
        )
        .await
        .unwrap();
    let web_action = &report
        .applied
        .iter()
        .find(|a| a.object == web)
        .unwrap()
        .action;
    assert_eq!(*web_action, ApplyAction::Configured);
    let obj = kube.get(&web).await.unwrap().unwrap();
    assert_eq!(obj.data["spec"]["replicas"], 1);

    // Drop the ConfigMap: pruned.
    let report = kube
        .apply_set(
            &inv,
            parse_manifests(&manifests(false, 1), "it").unwrap(),
            &opts,
        )
        .await
        .unwrap();
    assert_eq!(report.pruned.len(), 1, "{report:#?}");
    assert_eq!(report.pruned[0].object.name, "extra");
    assert_eq!(report.pruned[0].action, DeleteAction::Deleted);
    let extra = ObjectRef::new("v1", "ConfigMap", Some(NS), "extra");
    assert!(kube.get(&extra).await.unwrap().is_none());
    assert_eq!(
        kube.inventory_objects(&inv).await.unwrap().unwrap().len(),
        6
    );

    // Generic condition wait, secret read, log tail.
    let job = ObjectRef::new("batch/v1", "Job", Some(NS), "once");
    kube.wait_condition(&job, "Complete", &wait).await.unwrap();
    let token = kube.secret_data(NS, "creds", "token").await.unwrap();
    assert_eq!(token.expose_secret(), b"s3cr3t");
    assert!(matches!(
        kube.secret_data(NS, "creds", "nope").await,
        Err(KubeError::SecretKey { .. })
    ));
    let logs = kube
        .logs_tail_for_selector(NS, "app=web", 10, 5)
        .await
        .unwrap();
    assert!(
        logs.iter().any(|l| l.text.contains("hello-from-kiti")),
        "{logs:?}"
    );

    // delete_set removes everything, CRs before the CRD, the namespace last.
    let deleted = kube
        .delete_set(&inv, &DeleteOptions::default())
        .await
        .unwrap();
    assert_eq!(deleted.len(), 6, "{deleted:#?}");
    assert_eq!(deleted.last().unwrap().object.kind, "Namespace");
    assert!(kube.inventory_objects(&inv).await.unwrap().is_none());
    let ns = ObjectRef::new("v1", "Namespace", None, NS);
    assert!(kube.get(&ns).await.unwrap().is_none());
    let crd = ObjectRef::new(
        "apiextensions.k8s.io/v1",
        "CustomResourceDefinition",
        None,
        "widgets.it.kiti.dev",
    );
    assert!(kube.get(&crd).await.unwrap().is_none());
}

#[tokio::test]
async fn rejects_namespace_on_cluster_scoped_and_reports_timeouts() {
    let Some(kube) = client().await else { return };
    let ns = "kiti-kube-it-bad";

    let bad = parse_manifests(
        "apiVersion: rbac.authorization.k8s.io/v1\nkind: ClusterRole\nmetadata: {name: x, namespace: default}\n",
        "bad",
    )
    .unwrap();
    let strict = ApplyOptions {
        strict: true,
        ..ApplyOptions::default()
    };
    let err = kube.apply(bad.clone(), &strict).await.unwrap_err();
    assert!(matches!(err, KubeError::InvalidObject { .. }), "{err}");
    // Charts get Helm's leniency: the namespace is dropped.
    let dry = ApplyOptions {
        dry_run: true,
        ..ApplyOptions::default()
    };
    let applied = kube.apply(bad, &dry).await.unwrap();
    assert_eq!(applied[0].object.namespace, None);

    let unknown = parse_manifests(
        "apiVersion: nope.kiti.dev/v1\nkind: Nope\nmetadata: {name: x}\n",
        "u",
    )
    .unwrap();
    let err = kube
        .apply(unknown, &ApplyOptions::default())
        .await
        .unwrap_err();
    assert!(matches!(err, KubeError::UnknownKind { .. }), "{err}");

    // Default namespace is filled in; a broken image times out with a readable reason.
    let text = format!(
        "apiVersion: v1\nkind: Namespace\nmetadata: {{name: {ns}}}\n---\n\
         apiVersion: apps/v1\nkind: Deployment\nmetadata: {{name: broken}}\n\
         spec:\n  selector: {{matchLabels: {{app: broken}}}}\n  template:\n    metadata: {{labels: {{app: broken}}}}\n\
         \x20   spec:\n      containers: [{{name: c, image: 'registry.invalid/none:1'}}]\n"
    );
    let inv = Inventory::new("kiti-kube-it-bad").unwrap();
    let opts = ApplySetOptions {
        apply: ApplyOptions {
            default_namespace: Some(ns.into()),
            ..ApplyOptions::default()
        },
        prune: true,
        ..ApplySetOptions::default()
    };
    let report = kube
        .apply_set(&inv, parse_manifests(&text, "broken").unwrap(), &opts)
        .await
        .unwrap();
    assert_eq!(report.applied[1].object.namespace.as_deref(), Some(ns));
    let err = kube
        .wait_ready(
            &refs(&report),
            &WaitOptions::with_timeout(Duration::from_secs(8)),
        )
        .await
        .unwrap_err();
    let msg = err.to_string();
    eprintln!("{msg}");
    let KubeError::WaitTimeout { pending, .. } = &err else {
        panic!("{err}");
    };
    assert_eq!(pending.len(), 1, "{msg}");
    assert!(
        pending[0]
            .object
            .contains("Deployment kiti-kube-it-bad/broken"),
        "{msg}"
    );
    assert!(msg.contains("replicas"), "{msg}");

    let deleted = kube
        .delete_set(
            &inv,
            &DeleteOptions {
                propagation: kiti_kube::Propagation::Background,
                ..DeleteOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(deleted.len(), 2);
    assert!(deleted.iter().all(|d| d.action == DeleteAction::Deleted));
}

#[tokio::test]
async fn strict_apply_refuses_unknown_fields() {
    let Some(kube) = client().await else { return };
    // Built-in kinds refuse unknown fields anyway; for custom resources
    // only a strict apply is sure to.
    let crd = parse_manifests(
        "apiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\n\
         metadata: {name: strictchecks.kiti.dev}\nspec:\n  group: kiti.dev\n  scope: Cluster\n\
         \x20 names: {plural: strictchecks, singular: strictcheck, kind: StrictCheck}\n\
         \x20 versions:\n  - name: v1\n    served: true\n    storage: true\n    schema:\n\
         \x20     openAPIV3Schema:\n        type: object\n        properties:\n\
         \x20         spec: {type: object, properties: {a: {type: string}}}\n",
        "crd",
    )
    .unwrap();
    let cr = || {
        parse_manifests(
            "apiVersion: kiti.dev/v1\nkind: StrictCheck\nmetadata: {name: x}\nspec: {a: b, bogus: 1}\n",
            "cr",
        )
        .unwrap()
    };
    kube.apply(crd, &ApplyOptions::default()).await.unwrap();
    // Without `strict` the API server drops the field or, right after the
    // CRD is created, may refuse it too: only the strict refusal is
    // guaranteed.
    let lax = ApplyOptions {
        dry_run: true,
        ..ApplyOptions::default()
    };
    eprintln!(
        "lax apply: {:?}",
        kube.apply(cr(), &lax).await.map(|r| r.len())
    );
    let strict = ApplyOptions {
        strict: true,
        ..lax
    };
    let strict_result = kube.apply(cr(), &strict).await;
    kube.delete(
        vec![ObjectRef::new(
            "apiextensions.k8s.io/v1",
            "CustomResourceDefinition",
            None,
            "strictchecks.kiti.dev",
        )],
        &DeleteOptions::default(),
    )
    .await
    .unwrap();
    let err = strict_result.unwrap_err();
    assert!(
        err.to_string().contains("bogus") || format!("{err:?}").contains("bogus"),
        "{err:?}"
    );
}

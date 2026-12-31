// SPDX-License-Identifier: Apache-2.0
//! An in-memory API server for tests: discovery, get, list, server-side
//! apply (as a replace that keeps the status) and delete. Deleting a CRD or
//! a Namespace takes its instances or contents along, as in a real cluster.
//! Shared with the tests of `kiti-service`.
#![allow(
    dead_code,
    unreachable_pub,
    reason = "included by several test targets, each using a part"
)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use kiti_kube::KubeClient;
use serde_json::{Value, json};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// `(group/version or v1, plural, kind, namespaced)` of the built-in kinds.
const KINDS: &[(&str, &str, &str, bool)] = &[
    ("v1", "configmaps", "ConfigMap", true),
    ("v1", "namespaces", "Namespace", false),
    (
        "v1",
        "persistentvolumeclaims",
        "PersistentVolumeClaim",
        true,
    ),
    ("v1", "pods", "Pod", true),
    ("v1", "serviceaccounts", "ServiceAccount", true),
    ("batch/v1", "jobs", "Job", true),
    (
        "apiextensions.k8s.io/v1",
        "customresourcedefinitions",
        "CustomResourceDefinition",
        false,
    ),
];

/// URL prefix of a group version.
fn root(group_version: &str) -> String {
    if group_version.contains('/') {
        format!("/apis/{group_version}")
    } else {
        format!("/api/{group_version}")
    }
}

#[derive(Default)]
struct State {
    /// Objects by URL path.
    objects: BTreeMap<String, Value>,
    /// Status an object gets when it is created, by URL path.
    statuses: BTreeMap<String, Value>,
    /// URL paths of `DELETE` requests that found an object, in order.
    deleted: Vec<String>,
}

impl State {
    /// Built-in kinds and those of the stored CRDs.
    fn kinds(&self) -> Vec<(String, String, String, bool)> {
        let crds = self
            .objects
            .values()
            .filter(|o| o["kind"] == "CustomResourceDefinition")
            .map(|o| {
                let s = &o["spec"];
                let text = |v: &Value| v.as_str().unwrap().to_owned();
                (
                    format!("{}/{}", text(&s["group"]), text(&s["versions"][0]["name"])),
                    text(&s["names"]["plural"]),
                    text(&s["names"]["kind"]),
                    s["scope"] == "Namespaced",
                )
            });
        KINDS
            .iter()
            .map(|(gv, p, k, n)| ((*gv).into(), (*p).into(), (*k).into(), *n))
            .chain(crds)
            .collect()
    }

    /// Aggregated discovery of the core group (`/api`) or the others.
    fn discovery(&self, core: bool) -> Value {
        let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for (gv, plural, kind, namespaced) in self.kinds() {
            if gv.contains('/') == core {
                continue;
            }
            let (group, version) = gv.split_once('/').unwrap_or(("", &gv));
            groups.entry(gv.clone()).or_default().push(json!({
                "resource": plural,
                "responseKind": {"group": group, "version": version, "kind": kind},
                "scope": if namespaced { "Namespaced" } else { "Cluster" },
                "singularResource": kind.to_lowercase(),
                "verbs": ["get", "list", "patch", "delete"],
            }));
        }
        let items: Vec<Value> = groups
            .into_iter()
            .map(|(gv, resources)| {
                let (group, version) = gv.split_once('/').unwrap_or(("", &gv));
                json!({"metadata": {"name": group}, "versions": [
                    {"version": version, "freshness": "Current", "resources": resources}]})
            })
            .collect();
        json!({"kind": "APIGroupDiscoveryList", "apiVersion": "apidiscovery.k8s.io/v2",
               "metadata": {}, "items": items})
    }

    /// The list at `path`, when it is a collection.
    fn list(&self, path: &str) -> Option<Value> {
        let (gv, plural, kind, _) = self.kinds().into_iter().find(|(gv, plural, _, _)| {
            path.strip_prefix(&root(gv))
                .is_some_and(|rest| rest.ends_with(&format!("/{plural}")))
        })?;
        let scope = path.strip_suffix(&plural)?;
        let items: Vec<&Value> = self
            .objects
            .iter()
            .filter(|(p, o)| p.starts_with(scope) && o["kind"] == kind.as_str())
            .map(|(_, o)| o)
            .collect();
        Some(
            json!({"kind": format!("{kind}List"), "apiVersion": gv, "metadata": {},
                    "items": items}),
        )
    }

    fn apply(&mut self, path: &str, mut obj: Value) -> Value {
        let status = match self.objects.get(path) {
            Some(old) => old["status"].clone(),
            None => {
                self.statuses
                    .get(path)
                    .cloned()
                    .unwrap_or_else(|| match obj["kind"].as_str() {
                        Some("Namespace") => json!({"phase": "Active"}),
                        Some("CustomResourceDefinition") => {
                            json!({"conditions": [{"type": "Established", "status": "True"}]})
                        }
                        _ => Value::Null,
                    })
            }
        };
        if !status.is_null() {
            obj["status"] = status;
        }
        self.objects.insert(path.to_owned(), obj.clone());
        obj
    }

    fn delete(&mut self, path: &str) -> Option<Value> {
        let obj = self.objects.remove(path)?;
        self.deleted.push(path.to_owned());
        if obj["kind"] == "Namespace" {
            let inside = format!("/namespaces/{}/", obj["metadata"]["name"].as_str().unwrap());
            self.objects.retain(|p, _| !p.contains(&inside));
        }
        if obj["kind"] == "CustomResourceDefinition" {
            self.objects
                .retain(|_, o| o["kind"] != obj["spec"]["names"]["kind"]);
        }
        Some(obj)
    }
}

/// The server and its objects.
pub struct FakeApi {
    server: MockServer,
    state: Arc<Mutex<State>>,
}

struct Handler(Arc<Mutex<State>>);

impl Respond for Handler {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let mut state = self.0.lock().unwrap();
        let path = req.url.path();
        let found = match req.method.as_str() {
            "GET" if path == "/api" || path == "/apis" => Some(state.discovery(path == "/api")),
            "GET" => state
                .objects
                .get(path)
                .cloned()
                .or_else(|| state.list(path)),
            "PATCH" => Some(state.apply(path, serde_json::from_slice(&req.body).unwrap())),
            "DELETE" => state.delete(path),
            other => panic!("unexpected {other} {path}"),
        };
        match found {
            Some(v) => ResponseTemplate::new(200).set_body_json(v),
            None => ResponseTemplate::new(404).set_body_json(json!({
                "kind": "Status", "apiVersion": "v1", "status": "Failure",
                "reason": "NotFound", "message": format!("{path} not found"), "code": 404,
            })),
        }
    }
}

impl FakeApi {
    pub async fn start() -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(Handler(state.clone()))
            .mount(&server)
            .await;
        Self { server, state }
    }

    pub async fn client(&self) -> KubeClient {
        let yaml = format!(
            "apiVersion: v1\nkind: Config\ncurrent-context: t\n\
             clusters: [{{name: t, cluster: {{server: '{}'}}}}]\n\
             contexts: [{{name: t, context: {{cluster: t, user: t}}}}]\n\
             users: [{{name: t, user: {{}}}}]\n",
            self.server.uri()
        );
        KubeClient::from_kubeconfig_yaml(&yaml, None).await.unwrap()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// The object at `path` gets `status` when it is created.
    pub fn status_on_create(&self, path: &str, status: Value) {
        self.state().statuses.insert(path.to_owned(), status);
    }

    pub fn exists(&self, path: &str) -> bool {
        self.state().objects.contains_key(path)
    }

    /// Paths deleted by request (not along with a CRD or Namespace).
    pub fn deleted(&self) -> Vec<String> {
        self.state().deleted.clone()
    }
}

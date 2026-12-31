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

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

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
        "admissionregistration.k8s.io/v1",
        "validatingwebhookconfigurations",
        "ValidatingWebhookConfiguration",
        false,
    ),
    // Computed: can be read, not deleted.
    ("metrics.k8s.io/v1beta1", "pods", "PodMetrics", true),
    (
        "apiregistration.k8s.io/v1",
        "apiservices",
        "APIService",
        false,
    ),
    // Served by the backend of an APIService.
    ("things.example.com/v1", "things", "Thing", true),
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
    /// Error codes that applying returns, by URL path.
    patch_errors: BTreeMap<String, u16>,
    /// URL paths whose `PATCH` is carried out but not answered, and how many
    /// are still answered before that.
    hanging: BTreeMap<String, usize>,
    /// Every request that was not a `GET`: method, path and query.
    writes: Vec<(String, String, String)>,
    /// URL paths of `DELETE` requests that found an object, in order.
    deleted: Vec<String>,
    /// Error codes that these lists return, by URL path.
    list_errors: BTreeMap<String, u16>,
    /// Kinds discovery leaves out.
    hidden: BTreeSet<String>,
    /// URL paths of objects a `DELETE` does not make disappear.
    lingering: BTreeSet<String>,
    /// How long lists take for each object they return.
    list_delay: Duration,
    /// URL paths whose `DELETE` is refused.
    protected: BTreeSet<String>,
    /// Error code, and how many more times reading an existing object
    /// returns it, by URL path.
    get_errors: BTreeMap<String, (u16, usize)>,
}

impl State {
    /// Built-in kinds and those of the stored CRDs, but for refused ones.
    fn kinds(&self) -> Vec<(String, String, String, bool)> {
        let crds = self
            .objects
            .values()
            .filter(|o| o["kind"] == "CustomResourceDefinition")
            .filter(|o| {
                let refused = json!({"type": "Established", "status": "False"});
                let conditions = o["status"]["conditions"].as_array();
                !conditions.is_some_and(|c| c.contains(&refused))
            })
            .flat_map(|o| {
                let s = &o["spec"];
                let text = |v: &Value| v.as_str().unwrap().to_owned();
                let versions = s["versions"].as_array().unwrap().iter();
                versions.filter(|v| v["served"] == true).map(move |v| {
                    (
                        format!("{}/{}", text(&s["group"]), text(&v["name"])),
                        text(&s["names"]["plural"]),
                        text(&s["names"]["kind"]),
                        s["scope"] == "Namespaced",
                    )
                })
            });
        KINDS
            .iter()
            .map(|(gv, p, k, n)| ((*gv).into(), (*p).into(), (*k).into(), *n))
            .chain(crds)
            .filter(|(_, _, kind, _)| !self.hidden.contains(kind))
            .collect()
    }

    /// Aggregated discovery of the core group (`/api`) or the others.
    fn discovery(&self, core: bool) -> Value {
        // Resources by group and version.
        let mut groups: BTreeMap<String, BTreeMap<String, Vec<Value>>> = BTreeMap::new();
        for (gv, plural, kind, namespaced) in self.kinds() {
            if gv.contains('/') == core {
                continue;
            }
            let (group, version) = gv.split_once('/').unwrap_or(("", &gv));
            let verbs: &[&str] = if kind == "PodMetrics" {
                &["get", "list"]
            } else {
                &["get", "list", "patch", "delete"]
            };
            let versions = groups.entry(group.to_owned()).or_default();
            versions.entry(version.to_owned()).or_default().push(json!({
                "resource": plural,
                "responseKind": {"group": group, "version": version, "kind": kind},
                "scope": if namespaced { "Namespaced" } else { "Cluster" },
                "singularResource": kind.to_lowercase(),
                "verbs": verbs,
            }));
        }
        let items: Vec<Value> = groups
            .into_iter()
            .map(|(group, versions)| {
                let versions: Vec<Value> = versions
                    .into_iter()
                    .map(|(version, resources)| {
                        json!({"version": version, "freshness": "Current", "resources": resources})
                    })
                    .collect();
                json!({"metadata": {"name": group}, "versions": versions})
            })
            .collect();
        json!({"kind": "APIGroupDiscoveryList", "apiVersion": "apidiscovery.k8s.io/v2",
               "metadata": {}, "items": items})
    }

    /// The list at `path`, when it is a collection, or the error to return.
    fn list(&self, path: &str) -> Option<Result<Value, u16>> {
        let (gv, plural, kind, _) = self.kinds().into_iter().find(|(gv, plural, _, _)| {
            path.strip_prefix(&root(gv))
                .is_some_and(|rest| rest.ends_with(&format!("/{plural}")))
        })?;
        if let Some(code) = self.list_errors.get(path) {
            return Some(Err(*code));
        }
        let scope = path.strip_suffix(&plural)?;
        let items: Vec<&Value> = self
            .objects
            .iter()
            .filter(|(p, o)| p.starts_with(scope) && o["kind"] == kind.as_str())
            .map(|(_, o)| o)
            .collect();
        Some(Ok(json!({
            "kind": format!("{kind}List"), "apiVersion": gv, "metadata": {}, "items": items,
        })))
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
            let spec = &obj["spec"];
            let group = format!("/apis/{}/", spec["group"].as_str().unwrap());
            let plural = format!("/{}/", spec["names"]["plural"].as_str().unwrap());
            self.objects
                .retain(|p, _| !(p.starts_with(&group) && p.contains(&plural)));
        }
        Some(obj)
    }
}

/// The server and its objects.
pub struct FakeApi {
    server: MockServer,
    state: Arc<Mutex<State>>,
}

/// An error response, as the API server words it.
fn failure(code: u16, reason: &str, message: &str) -> ResponseTemplate {
    ResponseTemplate::new(code).set_body_json(json!({
        "kind": "Status", "apiVersion": "v1", "status": "Failure",
        "reason": reason, "message": message, "code": code,
    }))
}

/// Cuts `list` to the page `req` asks for; its length.
fn page(list: &mut Value, req: &Request) -> u32 {
    let param = |name: &str| {
        let found = req.url.query_pairs().find(|(k, _)| k == name);
        found.map(|(_, v)| v.parse::<usize>().unwrap())
    };
    let items = list["items"].as_array_mut().unwrap();
    items.drain(..param("continue").unwrap_or(0));
    let limit = param("limit").unwrap_or(usize::MAX);
    if items.len() > limit {
        items.truncate(limit);
        let next = param("continue").unwrap_or(0) + limit;
        list["metadata"]["continue"] = next.to_string().into();
    }
    u32::try_from(list["items"].as_array().unwrap().len()).unwrap()
}

struct Handler(Arc<Mutex<State>>);

impl Respond for Handler {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let mut state = self.0.lock().unwrap();
        let path = req.url.path();
        let query = req.url.query().unwrap_or_default();
        if req.method.as_str() != "GET" {
            let method = req.method.as_str().to_owned();
            state
                .writes
                .push((method, path.to_owned(), query.to_owned()));
        }
        let dry_run = query.contains("dryRun=All");
        if req.method.as_str() == "DELETE" && state.protected.contains(path) {
            return failure(403, "Forbidden", &format!("{path} is protected"));
        }
        if req.method.as_str() == "GET"
            && state.objects.contains_key(path)
            && let Some((code, left)) = state.get_errors.get_mut(path).filter(|(_, n)| *n > 0)
        {
            *left -= 1;
            return failure(*code, "Refused", "no answers today");
        }
        if req.method.as_str() == "PATCH"
            && let Some(code) = state.patch_errors.get(path)
        {
            return failure(*code, "Refused", "no applies today");
        }
        let found = match req.method.as_str() {
            "GET" if path == "/api" || path == "/apis" => Some(state.discovery(path == "/api")),
            "GET" if path == "/version" => Some(json!({
                "major": "1", "minor": "34", "gitVersion": "v1.34.0", "gitCommit": "",
                "gitTreeState": "", "buildDate": "", "goVersion": "", "compiler": "",
                "platform": "",
            })),
            "GET" => match (state.objects.get(path), state.list(path)) {
                (Some(o), _) => Some(o.clone()),
                (None, Some(Err(code))) => return failure(code, "Refused", "no lists today"),
                (None, Some(Ok(list))) => Some(list),
                (None, None) => None,
            },
            // Nothing is stored, and the namespace has to exist.
            "PATCH" if dry_run => {
                let namespace = path
                    .split_once("/namespaces/")
                    .and_then(|(_, rest)| rest.split_once('/'))
                    .map(|(ns, _)| format!("/api/v1/namespaces/{ns}"));
                match namespace {
                    Some(ns) if !state.objects.contains_key(&ns) => None,
                    _ => Some(serde_json::from_slice(&req.body).unwrap()),
                }
            }
            "PATCH" => Some(state.apply(path, serde_json::from_slice(&req.body).unwrap())),
            "DELETE" if state.lingering.contains(path) => {
                state.deleted.push(path.to_owned());
                state.objects.get(path).cloned()
            }
            "DELETE" => state.delete(path),
            other => panic!("unexpected {other} {path}"),
        };
        match found {
            Some(mut v) if v["items"].is_array() && v["kind"] != "APIGroupDiscoveryList" => {
                let len = page(&mut v, req);
                ResponseTemplate::new(200)
                    .set_body_json(v)
                    .set_delay(state.list_delay * len)
            }
            Some(v) => {
                let hangs = req.method.as_str() == "PATCH"
                    && state.hanging.get_mut(path).is_some_and(|left| {
                        let hangs = *left == 0;
                        *left = left.saturating_sub(1);
                        hangs
                    });
                let delay = Duration::from_secs(if hangs { 3600 } else { 0 });
                ResponseTemplate::new(200).set_body_json(v).set_delay(delay)
            }
            None => failure(404, "NotFound", &format!("{path} not found")),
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

    pub fn kubeconfig(&self) -> String {
        format!(
            "apiVersion: v1\nkind: Config\ncurrent-context: t\n\
             clusters: [{{name: t, cluster: {{server: '{}'}}}}]\n\
             contexts: [{{name: t, context: {{cluster: t, user: t}}}}]\n\
             users: [{{name: t, user: {{}}}}]\n",
            self.server.uri()
        )
    }

    pub async fn client(&self) -> KubeClient {
        KubeClient::from_kubeconfig_yaml(&self.kubeconfig(), None)
            .await
            .unwrap()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// The object at `path` gets `status` when it is created.
    pub fn status_on_create(&self, path: &str, status: Value) {
        self.state().statuses.insert(path.to_owned(), status);
    }

    /// The list at `path` fails with `code`; `None`: works again.
    pub fn list_error(&self, path: &str, code: Option<u16>) {
        let mut state = self.state();
        match code {
            Some(code) => state.list_errors.insert(path.to_owned(), code),
            None => state.list_errors.remove(path),
        };
    }

    /// Requests to delete `path` are accepted, but it stays (a finalizer)
    /// until [`release`](Self::release).
    pub fn linger(&self, path: &str) {
        self.state().lingering.insert(path.to_owned());
    }

    pub fn release(&self, path: &str) {
        let mut state = self.state();
        state.lingering.remove(path);
        state.objects.remove(path);
    }

    /// Lists take `delay` for each object they return.
    pub fn list_delay(&self, delay: Duration) {
        self.state().list_delay = delay;
    }

    /// Puts `obj` at `path`, as if applied by someone else.
    pub fn insert(&self, path: &str, obj: Value) {
        self.state().objects.insert(path.to_owned(), obj);
    }

    /// Discovery no longer knows `kind`.
    pub fn hide_kind(&self, kind: &str) {
        self.state().hidden.insert(kind.to_owned());
    }

    /// Requests to delete `path` are refused.
    pub fn refuse_delete(&self, path: &str) {
        self.state().protected.insert(path.to_owned());
    }

    /// Reading `path` fails with `code` `times` times once it exists.
    pub fn get_errors(&self, path: &str, code: u16, times: usize) {
        let mut state = self.state();
        state.get_errors.insert(path.to_owned(), (code, times));
    }

    pub fn exists(&self, path: &str) -> bool {
        self.state().objects.contains_key(path)
    }

    /// Applying `path` works, but is never answered.
    pub fn hang(&self, path: &str) {
        self.hang_after(path, 0);
    }

    /// Like [`hang`](Self::hang), after `answered` more applies.
    pub fn hang_after(&self, path: &str, answered: usize) {
        self.state().hanging.insert(path.to_owned(), answered);
    }

    /// Every request is answered, and every apply accepted, again.
    pub fn recover(&self) {
        let mut state = self.state();
        state.hanging.clear();
        state.patch_errors.clear();
    }

    /// Runs `work` until the object at `path` exists, then drops it, as if
    /// kiti were killed there (with [`hang`](Self::hang): exactly there).
    pub async fn killed_at<T: std::fmt::Debug>(&self, path: &str, work: impl Future<Output = T>) {
        let created = async {
            while !self.exists(path) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::select! {
            r = work => panic!("ended before {path} was applied: {r:?}"),
            () = created => {}
            () = tokio::time::sleep(Duration::from_secs(20)) => panic!("{path} never applied"),
        }
    }

    /// The object at `path`.
    pub fn object(&self, path: &str) -> Value {
        self.state().objects[path].clone()
    }

    /// Applying `path` fails with `code`.
    pub fn patch_error(&self, path: &str, code: u16) {
        self.state().patch_errors.insert(path.to_owned(), code);
    }

    /// Every request so far that was not a `GET`.
    pub fn writes(&self) -> Vec<(String, String, String)> {
        self.state().writes.clone()
    }

    /// Paths deleted by request (not along with a CRD or Namespace).
    pub fn deleted(&self) -> Vec<String> {
        self.state().deleted.clone()
    }
}

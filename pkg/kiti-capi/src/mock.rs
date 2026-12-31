// SPDX-License-Identifier: Apache-2.0
//! A management cluster for tests: an in-memory API server whose
//! `MachineDeployment` scales down like Cluster API (Machines marked for
//! deletion first) and frees their hosts.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use kiti_config::LoadedKit;
use serde_json::{Value, json};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use crate::{Capi, DELETE_MACHINE};

const KINDS: &[(&str, &str, &str, &str)] = &[
    ("", "v1", "Secret", "secrets"),
    ("metal3.io", "v1alpha1", "BareMetalHost", "baremetalhosts"),
    ("cluster.x-k8s.io", "v1beta2", "Machine", "machines"),
    (
        "cluster.x-k8s.io",
        "v1beta2",
        "MachineDeployment",
        "machinedeployments",
    ),
    (
        "controlplane.cluster.x-k8s.io",
        "v1beta2",
        "RKE2ControlPlane",
        "rke2controlplanes",
    ),
    (
        "infrastructure.cluster.x-k8s.io",
        "v1beta2",
        "Metal3Machine",
        "metal3machines",
    ),
];

/// Objects by `<plural>/<name>`.
type Objects = Arc<Mutex<BTreeMap<String, Value>>>;

pub(crate) struct Mgmt {
    pub(crate) objects: Objects,
    pub(crate) dir: tempfile::TempDir,
    server: MockServer,
}

struct ApiServer(Objects);

fn discovery(core: bool) -> Value {
    let mut groups = BTreeMap::<&str, Vec<Value>>::new();
    for (group, version, kind, plural) in KINDS.iter().filter(|k| k.0.is_empty() == core) {
        groups.entry(group).or_default().push(json!({
            "resource": plural,
            "responseKind": {"group": group, "version": version, "kind": kind},
            "scope": "Namespaced",
            "singularResource": kind.to_lowercase(),
            "verbs": ["get", "list", "patch", "delete"],
        }));
    }
    let items: Vec<Value> = groups
        .into_iter()
        .map(|(g, resources)| {
            let version = resources[0]["responseKind"]["version"].clone();
            json!({"metadata": {"name": g}, "versions": [
                {"version": version, "freshness": "Current", "resources": resources},
            ]})
        })
        .collect();
    json!({
        "kind": "APIGroupDiscoveryList",
        "apiVersion": "apidiscovery.k8s.io/v2",
        "metadata": {},
        "items": items,
    })
}

fn merge(into: &mut Value, patch: &Value) {
    match patch {
        Value::Object(p) => {
            if !into.is_object() {
                *into = json!({});
            }
            for (k, v) in p {
                merge(&mut into[k.as_str()], v);
            }
        }
        v => *into = v.clone(),
    }
}

/// Delete Machines until `replicas` workers are left.
fn scale(objects: &mut BTreeMap<String, Value>, replicas: usize) {
    let mut workers: Vec<(bool, String)> = objects
        .iter()
        .filter(|(k, _)| k.starts_with("machines/w-"))
        .map(|(k, m)| {
            let kept = m["metadata"]["annotations"][DELETE_MACHINE].is_null();
            (kept, k["machines/".len()..].to_owned())
        })
        .collect();
    workers.sort();
    let gone = workers.len().saturating_sub(replicas);
    for (_, name) in workers.into_iter().take(gone) {
        objects.remove(&format!("machines/{name}"));
        objects.remove(&format!("metal3machines/{name}"));
        if let Some(h) = objects.get_mut(&format!("baremetalhosts/{name}")) {
            h["spec"] = json!({});
        }
    }
}

impl Respond for ApiServer {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let ok = |v: &Value| {
            ResponseTemplate::new(200).set_body_raw(
                v.to_string(),
                "application/json;g=apidiscovery.k8s.io;v=v2;as=APIGroupDiscoveryList",
            )
        };
        let path = req.url.path().trim_matches('/').to_owned();
        if path == "api" || path == "apis" {
            return ok(&discovery(path == "api"));
        }
        // …/namespaces/<ns>/<plural>[/<name>]
        let rest: Vec<&str> = path
            .split('/')
            .skip_while(|s| *s != "namespaces")
            .skip(2)
            .collect();
        let mut objects = self.0.lock().unwrap();
        let not_found = || {
            ResponseTemplate::new(404).set_body_json(json!({
                "kind": "Status", "apiVersion": "v1", "metadata": {}, "status": "Failure",
                "message": "not found", "reason": "NotFound", "code": 404,
            }))
        };
        let [plural, name @ ..] = rest.as_slice() else {
            return not_found();
        };
        let Some(name) = name.first() else {
            let items: Vec<&Value> = objects
                .iter()
                .filter(|(k, _)| k.starts_with(&format!("{plural}/")))
                .map(|(_, v)| v)
                .collect();
            return ok(&json!({
                "kind": "List", "apiVersion": "v1", "metadata": {}, "items": items,
            }));
        };
        let key = format!("{plural}/{name}");
        if !objects.contains_key(&key) {
            return not_found();
        }
        match req.method.as_str() {
            "PATCH" => {
                let patch: Value = serde_json::from_slice(&req.body).unwrap();
                merge(objects.get_mut(&key).unwrap(), &patch);
                if let ("machinedeployments", Some(r)) =
                    (*plural, patch["spec"]["replicas"].as_u64())
                {
                    scale(&mut objects, usize::try_from(r).unwrap());
                }
                ok(&objects[&key])
            }
            "DELETE" => ok(&objects.remove(&key).unwrap()),
            _ => ok(&objects[&key]),
        }
    }
}

impl Mgmt {
    /// A cluster `edge` of control plane `cp-1` and `workers` (`w-…`),
    /// every host used by a Machine of its own name.
    pub(crate) async fn start(workers: &[&str]) -> Self {
        let objects = Objects::default();
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(ApiServer(Arc::clone(&objects)))
            .mount(&server)
            .await;
        let m = Self {
            objects,
            dir: tempfile::tempdir().unwrap(),
            server,
        };
        for n in std::iter::once(&"cp-1").chain(workers) {
            m.put(
                "baremetalhosts",
                n,
                json!({"spec": {"consumerRef": {"kind": "Metal3Machine", "name": n}}}),
            );
            m.put("metal3machines", n, json!({"metadata": {"ownerReferences": [
                {"kind": "Machine", "name": n, "apiVersion": "cluster.x-k8s.io/v1beta2", "uid": "u"},
            ]}}));
            m.put("machines", n, json!({}));
        }
        m.put(
            "rke2controlplanes",
            &crate::render::control_plane_name("edge"),
            json!({"spec": {"replicas": 1}}),
        );
        m.put(
            "machinedeployments",
            &crate::render::workers_name("edge"),
            json!({"spec": {"replicas": workers.len()}}),
        );
        m
    }

    pub(crate) fn put(&self, plural: &str, name: &str, mut object: Value) {
        let (group, version, kind, _) = KINDS.iter().find(|k| k.3 == plural).unwrap();
        object["apiVersion"] = json!(format!("{group}/{version}").trim_start_matches('/'));
        object["kind"] = json!(kind);
        merge(
            &mut object,
            &json!({"metadata": {"name": name, "namespace": "edge"}}),
        );
        self.objects
            .lock()
            .unwrap()
            .insert(format!("{plural}/{name}"), object);
    }

    pub(crate) fn has(&self, key: &str) -> bool {
        self.objects.lock().unwrap().contains_key(key)
    }

    pub(crate) fn workers(&self) -> Value {
        let key = format!("machinedeployments/{}", crate::render::workers_name("edge"));
        self.objects.lock().unwrap()[&key]["spec"]["replicas"].clone()
    }

    /// Set the workers' replicas without touching Machines.
    pub(crate) fn scale_to(&self, replicas: usize) {
        let name = crate::render::workers_name("edge");
        self.put(
            "machinedeployments",
            &name,
            json!({"spec": {"replicas": replicas}}),
        );
    }

    /// The kit listing `cp-1` and `workers`.
    pub(crate) fn capi(&self, workers: &[&str]) -> Capi {
        let kubeconfig = json!({
            "apiVersion": "v1", "kind": "Config", "current-context": "m",
            "clusters": [{"name": "m", "cluster": {"server": self.server.uri()}}],
            "users": [{"name": "m", "user": {}}],
            "contexts": [{"name": "m", "context": {"cluster": "m", "user": "m"}}],
        });
        let nodes: Vec<Value> = std::iter::once(&"cp-1")
            .chain(workers)
            .enumerate()
            .map(|(i, n)| {
                let roles = if *n == "cp-1" {
                    json!(["control-plane", "etcd"])
                } else {
                    json!(["worker"])
                };
                json!({"name": n, "address": format!("192.168.62.{}", 11 + i), "roles": roles})
            })
            .collect();
        let kit = serde_json::from_value(json!({
            "apiVersion": "kiti.dev/v1alpha1", "kind": "Kit", "metadata": {"name": "edge"},
            "spec": {"nodes": nodes, "cluster": {
                "provider": "capi",
                "management": {"kubeconfig": {"value": kubeconfig.to_string()}},
                "controlPlaneEndpoint": "192.168.62.200",
                "infrastructure": {
                    "provider": "metal3",
                    "image": {"url": "https://example.com/os.img", "checksum": format!("sha256:{}", "a".repeat(64))},
                    "provisioning": {"interface": "br0", "address": "192.168.62.1", "rangeStart": "192.168.62.100", "rangeEnd": "192.168.62.150"},
                },
            }},
        }))
        .unwrap();
        Capi::for_kit(&LoadedKit {
            kit,
            base_dir: self.dir.path().to_owned(),
            sources: Vec::new(),
        })
        .unwrap()
    }
}

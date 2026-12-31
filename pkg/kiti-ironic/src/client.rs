// SPDX-License-Identifier: Apache-2.0
//! A small client for the Ironic bare-metal API (standalone use).

use std::time::{Duration, Instant};

use reqwest::{Method, StatusCode};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use crate::{IronicEndpoint, IronicError};

/// Requested on every call; the server answers with its newest when lower.
const API_VERSION: &str = "latest";

/// A bare-metal node as Ironic reports it (the fields kiti reads).
#[derive(Clone, Debug, Deserialize)]
pub struct Node {
    pub uuid: String,
    #[serde(default)]
    pub name: Option<String>,
    pub provision_state: String,
    #[serde(default)]
    pub target_provision_state: Option<String>,
    #[serde(default)]
    pub power_state: Option<String>,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub maintenance: bool,
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub instance_info: Option<InstanceInfo>,
}

/// The image Ironic deploys, or deployed, to a node. The rest of the
/// document may hold the config drive, with the host key: not kept.
#[derive(Clone, Debug, Deserialize)]
pub struct InstanceInfo {
    #[serde(default)]
    pub image_os_hash_algo: Option<String>,
    #[serde(default)]
    pub image_os_hash_value: Option<String>,
}

/// Authenticated, CA-verified access to one Ironic API.
#[derive(Clone)]
pub struct IronicClient {
    http: reqwest::Client,
    api: Url,
    username: String,
    password: SecretString,
}

impl std::fmt::Debug for IronicClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IronicClient")
            .field("api", &self.api.as_str())
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

/// The message inside an Ironic error body (`{"error_message": "<json>"}`).
pub(crate) fn fault(body: &str) -> String {
    let outer: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let inner = match &outer["error_message"] {
        Value::String(s) => serde_json::from_str(s).unwrap_or_else(|_| json!({ "faultstring": s })),
        v => v.clone(),
    };
    inner["faultstring"]
        .as_str()
        .map_or_else(|| body.chars().take(300).collect(), ToOwned::to_owned)
}

impl IronicClient {
    pub fn new(endpoint: &IronicEndpoint) -> Result<Self, IronicError> {
        kiti_core::tls::ensure_crypto_provider();
        let cas =
            reqwest::Certificate::from_pem_bundle(&endpoint.ca_pem).map_err(IronicError::Http)?;
        let http = reqwest::Client::builder()
            .tls_certs_only(cas)
            .no_proxy()
            // httpd closes idle keep-alive connections after 5 s; a pooled
            // connection reused right then fails. Calls are few: no reuse.
            .pool_max_idle_per_host(0)
            .timeout(Duration::from_mins(1))
            .build()
            .map_err(IronicError::Http)?;
        Ok(Self {
            http,
            api: endpoint.api.clone(),
            username: endpoint.username.clone(),
            password: endpoint.password.clone(),
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.api.as_str().trim_end_matches('/'))
    }

    /// One call; `None` on 404. A busy node (409) is retried for a while.
    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Option<Value>, IronicError> {
        let deadline = Instant::now() + Duration::from_mins(2);
        loop {
            let mut req = self
                .http
                .request(method.clone(), self.url(path))
                .basic_auth(&self.username, Some(self.password.expose_secret()))
                .header("X-OpenStack-Ironic-API-Version", API_VERSION);
            if let Some(b) = body {
                req = req
                    .header("Content-Type", "application/json")
                    .body(serde_json::to_vec(b).expect("JSON serializes"));
            }
            let resp = req.send().await.map_err(IronicError::Http)?;
            let status = resp.status();
            let text = resp.text().await.map_err(IronicError::Http)?;
            if status == StatusCode::NOT_FOUND {
                return Ok(None);
            }
            if status == StatusCode::CONFLICT && Instant::now() < deadline {
                tracing::debug!(path, "node busy, retrying");
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            }
            if !status.is_success() {
                return Err(IronicError::Api {
                    call: format!("{method} {path}"),
                    status: status.as_u16(),
                    message: fault(&text),
                });
            }
            if text.trim().is_empty() {
                return Ok(Some(Value::Null));
            }
            return serde_json::from_str(&text)
                .map(Some)
                .map_err(|e| IronicError::Api {
                    call: format!("{method} {path}"),
                    status: status.as_u16(),
                    message: format!("unreadable response: {e}"),
                });
        }
    }

    async fn must(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, IronicError> {
        self.call(method.clone(), path, body)
            .await?
            .ok_or_else(|| IronicError::Api {
                call: format!("{method} {path}"),
                status: 404,
                message: "not found".into(),
            })
    }

    fn node_from(v: Value) -> Result<Node, IronicError> {
        serde_json::from_value(v).map_err(|e| IronicError::Api {
            call: "node".into(),
            status: 200,
            message: format!("unexpected node document: {e}"),
        })
    }

    /// The node named (or with UUID) `id`, if enrolled.
    pub async fn node(&self, id: &str) -> Result<Option<Node>, IronicError> {
        self.call(Method::GET, &format!("/v1/nodes/{id}"), None)
            .await?
            .map(Self::node_from)
            .transpose()
    }

    /// Every enrolled node.
    pub async fn nodes(&self) -> Result<Vec<Node>, IronicError> {
        let path = "/v1/nodes?fields=uuid,name,provision_state,target_provision_state";
        let mut v = self.must(Method::GET, path, None).await?;
        match v["nodes"].take() {
            Value::Array(nodes) => nodes.into_iter().map(Self::node_from).collect(),
            _ => Err(IronicError::Api {
                call: format!("GET {path}"),
                status: 200,
                message: "no list of nodes".into(),
            }),
        }
    }

    /// Enroll a node; `body` is an Ironic node document.
    pub async fn create_node(&self, body: &Value) -> Result<Node, IronicError> {
        Self::node_from(self.must(Method::POST, "/v1/nodes", Some(body)).await?)
    }

    pub async fn create_port(&self, node_uuid: &str, mac: &str) -> Result<(), IronicError> {
        let body = json!({ "node_uuid": node_uuid, "address": mac, "pxe_enabled": true });
        self.must(Method::POST, "/v1/ports", Some(&body)).await?;
        Ok(())
    }

    /// MAC addresses of the node's ports.
    pub async fn ports(&self, node_uuid: &str) -> Result<Vec<String>, IronicError> {
        let path = format!("/v1/ports?node={node_uuid}");
        let v = self.must(Method::GET, &path, None).await?;
        let ports = v["ports"].as_array().ok_or_else(|| IronicError::Api {
            call: format!("GET {path}"),
            status: 200,
            message: "no list of ports".into(),
        })?;
        Ok(ports
            .iter()
            .filter_map(|p| p["address"].as_str().map(ToOwned::to_owned))
            .collect())
    }

    /// Switch the node to another driver, with that driver's default
    /// interfaces. `driver_info` contains the BMC password.
    pub async fn change_driver(
        &self,
        id: &str,
        driver: &str,
        driver_info: &Value,
    ) -> Result<(), IronicError> {
        let ops = json!([
            { "op": "add", "path": "/driver", "value": driver },
            { "op": "add", "path": "/driver_info", "value": driver_info },
        ]);
        let path = format!("/v1/nodes/{id}?reset_interfaces=true");
        self.must(Method::PATCH, &path, Some(&ops)).await?;
        Ok(())
    }

    /// Apply a JSON patch to the node.
    pub async fn patch_node(&self, id: &str, ops: &Value) -> Result<(), IronicError> {
        self.must(Method::PATCH, &format!("/v1/nodes/{id}"), Some(ops))
            .await?;
        Ok(())
    }

    /// Request provision state `target` (`manage`, `provide`, `active`,
    /// `deleted`, …); `extra` fields (e.g. `configdrive`) go along.
    pub async fn provision(
        &self,
        id: &str,
        target: &str,
        extra: Option<Value>,
    ) -> Result<(), IronicError> {
        let mut body = extra.unwrap_or_else(|| json!({}));
        body["target"] = json!(target);
        self.must(
            Method::PUT,
            &format!("/v1/nodes/{id}/states/provision"),
            Some(&body),
        )
        .await?;
        Ok(())
    }

    /// Request power state `target` (`power on`, `power off`, `rebooting`).
    pub async fn power(&self, id: &str, target: &str) -> Result<(), IronicError> {
        self.must(
            Method::PUT,
            &format!("/v1/nodes/{id}/states/power"),
            Some(&json!({ "target": target })),
        )
        .await?;
        Ok(())
    }

    pub async fn set_maintenance(&self, id: &str, on: bool) -> Result<(), IronicError> {
        let path = format!("/v1/nodes/{id}/maintenance");
        if on {
            self.must(Method::PUT, &path, Some(&json!({ "reason": "kiti" })))
                .await?;
        } else {
            self.call(Method::DELETE, &path, None).await?;
        }
        Ok(())
    }

    /// Delete the node (and its ports). Absent nodes are fine.
    pub async fn delete_node(&self, id: &str) -> Result<(), IronicError> {
        self.call(Method::DELETE, &format!("/v1/nodes/{id}"), None)
            .await?;
        Ok(())
    }

    /// Interfaces that fail validation, as `interface: reason` lines.
    pub async fn validate(
        &self,
        id: &str,
        interfaces: &[&str],
    ) -> Result<Vec<String>, IronicError> {
        let v = self
            .must(Method::GET, &format!("/v1/nodes/{id}/validate"), None)
            .await?;
        Ok(interfaces
            .iter()
            .filter(|i| v[**i]["result"] != json!(true))
            .map(|i| format!("{i}: {}", v[*i]["reason"].as_str().unwrap_or("invalid")))
            .collect())
    }

    /// Poll until no provision state transition is pending; returns the
    /// node in whatever state it settled. A failure state counts as
    /// settled (Ironic keeps the target it failed to reach).
    pub async fn wait_settled(&self, id: &str, timeout: Duration) -> Result<Node, IronicError> {
        let start = Instant::now();
        loop {
            let node = self.node(id).await?.ok_or_else(|| IronicError::Api {
                call: format!("GET /v1/nodes/{id}"),
                status: 404,
                message: "node disappeared".into(),
            })?;
            if settled(&node) {
                return Ok(node);
            }
            if start.elapsed() > timeout {
                return Err(IronicError::Timeout {
                    node: id.to_owned(),
                    want: node.target_provision_state.unwrap_or_default(),
                    state: node.provision_state,
                    waited: timeout,
                });
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }

    /// Poll until the node reaches provision state `want` with no
    /// transition pending. Failure states end the wait with the node's
    /// `last_error`.
    pub async fn wait_provision(
        &self,
        id: &str,
        want: &str,
        timeout: Duration,
    ) -> Result<Node, IronicError> {
        self.poll(id, want, timeout, |n| {
            n.provision_state == want && n.target_provision_state.is_none()
        })
        .await
    }

    /// Poll until a node being deployed waits for its deploy ramdisk
    /// (`wait call-back`) or, past that, is `active`. Failure states end
    /// the wait with the node's `last_error`.
    pub async fn wait_ramdisk(&self, id: &str, timeout: Duration) -> Result<Node, IronicError> {
        let want = "wait call-back";
        self.poll(id, want, timeout, |n| {
            n.provision_state == want
                || (n.provision_state == "active" && n.target_provision_state.is_none())
        })
        .await
    }

    async fn poll(
        &self,
        id: &str,
        want: &str,
        timeout: Duration,
        done: impl Fn(&Node) -> bool,
    ) -> Result<Node, IronicError> {
        let start = Instant::now();
        let mut seen = String::new();
        loop {
            let node = self.node(id).await?.ok_or_else(|| IronicError::Api {
                call: format!("GET /v1/nodes/{id}"),
                status: 404,
                message: "node disappeared".into(),
            })?;
            if node.provision_state != seen {
                tracing::info!(node = id, state = %node.provision_state, "provision state");
                seen.clone_from(&node.provision_state);
            }
            if done(&node) {
                return Ok(node);
            }
            if is_failure(&node.provision_state) {
                return Err(IronicError::Provision {
                    node: id.to_owned(),
                    state: node.provision_state,
                    error: node.last_error.unwrap_or_default(),
                });
            }
            if start.elapsed() > timeout {
                return Err(IronicError::Timeout {
                    node: id.to_owned(),
                    want: want.to_owned(),
                    state: node.provision_state,
                    waited: timeout,
                });
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }

    /// Answers `true` when the API accepts our credentials and refuses
    /// anonymous requests.
    pub(crate) async fn ready(&self) -> Result<(), String> {
        let anon = self
            .http
            .get(self.url("/v1/nodes"))
            .send()
            .await
            .map_err(|e| format!("{e:#}"))?;
        if anon.status() != StatusCode::UNAUTHORIZED {
            return Err(format!("anonymous request returned {}", anon.status()));
        }
        self.call(Method::GET, "/v1/nodes", None)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("GET /v1/nodes returned 404")?;
        Ok(())
    }
}

/// Whether Ironic must not forget a node in `state`: anything but a state
/// from which provisioning can simply start again. States kiti does not
/// know count too.
pub(crate) fn in_progress(state: &str) -> bool {
    !is_failure(state)
        && !matches!(
            state,
            "enroll" | "verifying" | "manageable" | "available" | "active"
        )
}

fn is_failure(state: &str) -> bool {
    state.ends_with(" failed") || state == "error"
}

/// No transition pending: no target, or a failure state (`deploy failed`
/// keeps `target_provision_state: active`).
fn settled(node: &Node) -> bool {
    node.target_provision_state.is_none() || is_failure(&node.provision_state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fault_strings() {
        let body = r#"{"error_message": "{\"faultstring\": \"Node bm-1 is locked\", \"debuginfo\": null}"}"#;
        assert_eq!(fault(body), "Node bm-1 is locked");
        assert_eq!(fault(r#"{"error_message": "plain"}"#), "plain");
        assert_eq!(fault("<html>oops</html>"), "<html>oops</html>");
    }

    #[test]
    fn failure_states() {
        assert!(is_failure("deploy failed"));
        assert!(is_failure("clean failed"));
        assert!(is_failure("error"));
        assert!(!is_failure("deploying"));
        assert!(!is_failure("active"));
    }

    #[test]
    fn node_document() {
        let n: Node = serde_json::from_value(json!({
            "uuid": "u", "name": "bm-1", "provision_state": "active",
            "target_provision_state": null, "power_state": "power on",
            "last_error": null, "maintenance": false, "extra": {}
        }))
        .unwrap();
        assert_eq!(n.provision_state, "active");
        assert!(n.target_provision_state.is_none());
        assert!(settled(&n));
    }

    #[test]
    fn failed_deploy_is_settled() {
        // What Ironic reports after a failed deploy: the target stays.
        let n: Node = serde_json::from_value(json!({
            "uuid": "u", "provision_state": "deploy failed",
            "target_provision_state": "active",
            "last_error": "Failed to prepare to deploy."
        }))
        .unwrap();
        assert!(settled(&n));
        let n: Node = serde_json::from_value(json!({
            "uuid": "u", "provision_state": "deploying", "target_provision_state": "active"
        }))
        .unwrap();
        assert!(!settled(&n));
    }
}

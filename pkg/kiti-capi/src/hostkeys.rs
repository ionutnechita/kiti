// SPDX-License-Identifier: Apache-2.0
//! Host keys of Cluster API nodes, read over the workload cluster's API.
//!
//! The nodes of one role share their bootstrap data, so kiti cannot give
//! each one a host key of its own. Once a node is `Ready`, a short-lived pod
//! pinned to it prints `/etc/ssh/ssh_host_ed25519_key.pub` (mounted
//! read-only, nothing else of the host). The channel is the workload API,
//! whose TLS kiti verifies against the cluster CA, so the key is pinned
//! where kiti pins host keys ([`kiti_nodes::host_key_pin`]) and later SSH
//! connections verify against it without trust on first use.

use std::path::Path;
use std::time::Duration;

use kiti_core::fs::{MODE_PUBLIC, write_atomic};
use kiti_kube::KubeClient;
use kube::api::{DeleteParams, PostParams};
use serde_json::{Value, json};

use crate::{CapiError, api, error};

const NAMESPACE: &str = "kube-system";
const KEY: &str = "/etc/ssh/ssh_host_ed25519_key.pub";
const TIMEOUT: Duration = Duration::from_mins(5);
const POLL: Duration = Duration::from_secs(3);

/// Name of the reader pod for `node`.
pub fn pod_name(node: &str) -> String {
    format!("kiti-host-key-{node}")
}

/// The reader pod: on `node` only, every taint tolerated, no service
/// account token, unprivileged, the public key file its only host mount.
pub fn reader_pod(node: &str, image: &str) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": {
            "name": pod_name(node),
            "namespace": NAMESPACE,
            "labels": {"app.kubernetes.io/managed-by": "kiti"},
        },
        "spec": {
            "nodeName": node,
            "restartPolicy": "Never",
            "automountServiceAccountToken": false,
            "enableServiceLinks": false,
            "tolerations": [{"operator": "Exists"}],
            "securityContext": {
                "runAsNonRoot": true,
                "runAsUser": 65534,
                "runAsGroup": 65534,
                "seccompProfile": {"type": "RuntimeDefault"},
            },
            "containers": [{
                "name": "read",
                "image": image,
                "imagePullPolicy": "IfNotPresent",
                "command": ["cat", "/host/key.pub"],
                "securityContext": {
                    "allowPrivilegeEscalation": false,
                    "readOnlyRootFilesystem": true,
                    "capabilities": {"drop": ["ALL"]},
                },
                "volumeMounts": [{"name": "key", "mountPath": "/host/key.pub", "readOnly": true}],
            }],
            "volumes": [{"name": "key", "hostPath": {"path": KEY, "type": "File"}}],
        },
    })
}

/// `ssh-ed25519 AAAA…` from the pod's output: exactly one valid ed25519
/// public key line (the comment is dropped).
pub fn parse_key(out: &str) -> Result<String, String> {
    let lines: Vec<&str> = out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let [line] = lines.as_slice() else {
        return Err(format!("expected one key line, got {}", lines.len()));
    };
    let key = russh::keys::PublicKey::from_openssh(line).map_err(|e| e.to_string())?;
    if key.algorithm() != russh::keys::Algorithm::Ed25519 {
        return Err(format!("not an ed25519 key: {}", key.algorithm()));
    }
    let mut key = key;
    key.set_comment("");
    key.to_openssh().map_err(|e| e.to_string())
}

/// Read the host key of every node in `nodes` and pin it below `base`.
pub(crate) async fn pin(
    workload: &KubeClient,
    base: &Path,
    nodes: &[&str],
    image: &str,
) -> Result<(), CapiError> {
    for node in nodes {
        let key = read(workload, node, image).await?;
        let path = kiti_nodes::host_key_pin(base, node);
        if std::fs::read_to_string(&path).is_ok_and(|old| old.trim() == key) {
            continue;
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(error::io(dir))?;
        }
        write_atomic(&path, format!("{key}\n").as_bytes(), MODE_PUBLIC)
            .map_err(error::io(&path))?;
        tracing::info!(
            node,
            fingerprint = %fingerprint(&key),
            "pinned the node's SSH host key"
        );
    }
    Ok(())
}

/// Remove the pins of `nodes` that came from [`pin`] (a key kiti generated
/// itself, with its private half next to it, stays).
pub(crate) fn unpin(base: &Path, nodes: &[&str]) -> Result<(), CapiError> {
    for node in nodes {
        let path = kiti_nodes::host_key_pin(base, node);
        if path.with_extension("").exists() {
            continue;
        }
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(error::io(&path)(e));
            }
            _ => {}
        }
        // The node's directory, if nothing else is in it.
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir(dir);
        }
    }
    Ok(())
}

fn fingerprint(line: &str) -> String {
    russh::keys::PublicKey::from_openssh(line)
        .map(|k| k.fingerprint(russh::keys::HashAlg::Sha256).to_string())
        .unwrap_or_default()
}

async fn read(workload: &KubeClient, node: &str, image: &str) -> Result<String, CapiError> {
    let pods = api(workload, "v1", "Pod", Some(NAMESPACE))
        .await?
        .expect("Pods are always served");
    let name = pod_name(node);
    let failed = |reason: String| CapiError::HostKey {
        node: node.to_owned(),
        reason,
    };
    let kube_err = |op, source| CapiError::KubeApi {
        op,
        target: format!("Pod {NAMESPACE}/{name}"),
        source,
    };
    // A pod left over from an interrupted run.
    delete(&pods, &name).await?;
    let pod: kube::api::DynamicObject =
        serde_json::from_value(reader_pod(node, image)).expect("the pod is an object");
    pods.create(&PostParams::default(), &pod)
        .await
        .map_err(|e| kube_err("create", e))?;
    let result = async {
        let deadline = tokio::time::Instant::now() + TIMEOUT;
        loop {
            let phase = pods
                .get_opt(&name)
                .await
                .map_err(|e| kube_err("get", e))?
                .and_then(|p| {
                    serde_json::to_value(p)
                        .ok()?
                        .pointer("/status/phase")?
                        .as_str()
                        .map(str::to_owned)
                });
            match phase.as_deref() {
                Some("Succeeded") => break,
                Some("Failed") => {
                    let logs = workload
                        .pod_logs_tail(NAMESPACE, &name, None, 5)
                        .await
                        .unwrap_or_default();
                    return Err(failed(format!("the reader pod failed: {}", logs.trim())));
                }
                _ if tokio::time::Instant::now() >= deadline => {
                    return Err(failed(format!(
                        "the reader pod did not finish within {TIMEOUT:?} (phase {})",
                        phase.as_deref().unwrap_or("unknown")
                    )));
                }
                _ => tokio::time::sleep(POLL).await,
            }
        }
        let out = workload.pod_logs_tail(NAMESPACE, &name, None, 5).await?;
        parse_key(&out).map_err(failed)
    }
    .await;
    delete(&pods, &name).await?;
    result
}

async fn delete(pods: &kube::Api<kube::api::DynamicObject>, name: &str) -> Result<(), CapiError> {
    match pods.delete(name, &DeleteParams::default()).await {
        Ok(_) => Ok(()),
        Err(kube::Error::Api(s)) if s.code == 404 => Ok(()),
        Err(source) => Err(CapiError::KubeApi {
            op: "delete",
            target: format!("Pod {NAMESPACE}/{name}"),
            source,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ED: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIB0y4MASh/I0vJ5hB8V09ac+FzTZ/O0A6UlGw0tnJFg2";
    const RSA: &str = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAAAgQC0/sznOryI9C+03OLdOPrOacstd/hA5yGNyDn/PkrSbDnV4c/1dZ9DmC6clF5B4VxUqqgs+z0fbMUyMABeENEwA4LT9bqQi6NyzBK36mE9s6RWfyc/uPHys3JGPJGmZyOqWjBeDhR/l9qLrFMg/jVW2t6iI1ueAzgvxUX371IcHw==";

    #[test]
    fn the_pod_reads_only_the_public_key_on_its_node() {
        let p = reader_pod("cp-1", "docker.io/rancher/hardened-kubernetes:v1");
        assert_eq!(p["metadata"]["name"], "kiti-host-key-cp-1");
        assert_eq!(p["metadata"]["namespace"], "kube-system");
        let spec = &p["spec"];
        assert_eq!(spec["nodeName"], "cp-1");
        assert_eq!(spec["restartPolicy"], "Never");
        assert_eq!(spec["automountServiceAccountToken"], false);
        assert_eq!(spec["securityContext"]["runAsNonRoot"], true);
        let volumes = spec["volumes"].as_array().unwrap();
        assert_eq!(volumes.len(), 1);
        assert_eq!(
            volumes[0]["hostPath"],
            json!({"path": "/etc/ssh/ssh_host_ed25519_key.pub", "type": "File"})
        );
        let c = &spec["containers"][0];
        assert_eq!(c["volumeMounts"][0]["readOnly"], true);
        assert_eq!(c["command"], json!(["cat", "/host/key.pub"]));
        assert_eq!(c["securityContext"]["capabilities"]["drop"], json!(["ALL"]));
        assert!(
            spec.get("hostNetwork").is_none() && c["securityContext"].get("privileged").is_none()
        );
    }

    #[test]
    fn exactly_one_ed25519_key_is_accepted() {
        assert_eq!(
            parse_key(&format!("ssh-ed25519 {ED} root@cp-1\n")).unwrap(),
            format!("ssh-ed25519 {ED}")
        );
        assert!(parse_key("").unwrap_err().contains("got 0"));
        assert!(
            parse_key(&format!("ssh-ed25519 {ED}\nssh-ed25519 {ED}\n"))
                .unwrap_err()
                .contains("got 2")
        );
        assert!(parse_key("cat: can't open").is_err());
        assert!(parse_key("ssh-ed25519 AAAAnotbase64!").is_err());
        assert!(parse_key(RSA).unwrap_err().contains("not an ed25519"));
    }

    #[test]
    fn pins_from_the_api_are_removed_generated_ones_stay() {
        let d = tempfile::tempdir().unwrap();
        for n in ["capi-1", "os-1"] {
            let p = kiti_nodes::host_key_pin(d.path(), n);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, format!("ssh-ed25519 {ED}\n")).unwrap();
        }
        let generated = kiti_nodes::host_key_pin(d.path(), "os-1").with_extension("");
        std::fs::write(&generated, "private").unwrap();
        unpin(d.path(), &["capi-1", "os-1", "never-pinned"]).unwrap();
        assert!(!kiti_nodes::host_key_pin(d.path(), "capi-1").exists());
        assert!(
            !kiti_nodes::host_key_pin(d.path(), "capi-1")
                .parent()
                .unwrap()
                .exists()
        );
        assert!(kiti_nodes::host_key_pin(d.path(), "os-1").exists());
        assert!(fingerprint(&format!("ssh-ed25519 {ED}")).starts_with("SHA256:"));
    }
}

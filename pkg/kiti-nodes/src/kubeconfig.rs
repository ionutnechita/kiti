// SPDX-License-Identifier: Apache-2.0
//! The cluster's admin kubeconfig in the workspace.

use std::path::{Path, PathBuf};

use kiti_core::Workspace;
use kiti_core::fs::{MODE_SECRET, write_atomic};
use serde_norway::Value;

use crate::NodesError;

/// `.kiti/run/kubeconfig` (mode 0600), shared by every provider.
pub fn path(ws: &Workspace) -> PathBuf {
    ws.run_dir().join("kubeconfig")
}

/// Point every cluster entry of `kubeconfig` at `server`
/// (`https://<address>:6443`) and rename cluster, user and context to
/// `name`. Nodes write kubeconfigs for `127.0.0.1`; the Day-0 host needs
/// a reachable address.
pub fn rewrite(kubeconfig: &[u8], server: &str, name: &str) -> Result<Vec<u8>, NodesError> {
    let bad = |m: &str| NodesError::Kubeconfig(m.to_owned());
    let mut doc: Value =
        serde_norway::from_slice(kubeconfig).map_err(|e| NodesError::Kubeconfig(e.to_string()))?;
    let rename = |list: &mut Value, inner: &str| -> Result<(), NodesError> {
        let items = list
            .as_sequence_mut()
            .ok_or_else(|| bad("expected a list"))?;
        if items.len() != 1 {
            return Err(bad("expected exactly one cluster, user and context"));
        }
        items[0]["name"] = Value::from(name);
        if inner == "context" {
            items[0]["context"]["cluster"] = Value::from(name);
            items[0]["context"]["user"] = Value::from(name);
        }
        Ok(())
    };
    rename(&mut doc["clusters"], "cluster")?;
    rename(&mut doc["users"], "user")?;
    rename(&mut doc["contexts"], "context")?;
    doc["clusters"][0]["cluster"]["server"] = Value::from(server);
    doc["current-context"] = Value::from(name);
    serde_norway::to_string(&doc)
        .map(String::into_bytes)
        .map_err(|e| NodesError::Kubeconfig(e.to_string()))
}

/// Write the kubeconfig atomically with mode 0600.
pub fn store(path: &Path, data: &[u8]) -> Result<(), NodesError> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|source| NodesError::Io {
            path: dir.to_owned(),
            source,
        })?;
    }
    write_atomic(path, data, MODE_SECRET).map_err(|source| NodesError::Io {
        path: path.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const K: &str = "apiVersion: v1
kind: Config
clusters:
- cluster:
    certificate-authority-data: Q0E=
    server: https://127.0.0.1:6443
  name: default
contexts:
- context:
    cluster: default
    user: default
  name: default
current-context: default
users:
- name: default
  user:
    client-certificate-data: Q0VSVA==
";

    #[test]
    fn rewrites_server_and_names() {
        let out = rewrite(K.as_bytes(), "https://10.0.0.5:6443", "edge").unwrap();
        let v: Value = serde_norway::from_slice(&out).unwrap();
        assert_eq!(
            v["clusters"][0]["cluster"]["server"],
            "https://10.0.0.5:6443"
        );
        assert_eq!(
            v["clusters"][0]["cluster"]["certificate-authority-data"],
            "Q0E="
        );
        assert_eq!(v["contexts"][0]["context"]["cluster"], "edge");
        assert_eq!(v["users"][0]["name"], "edge");
        assert_eq!(v["current-context"], "edge");
    }

    #[test]
    fn rejects_garbage() {
        assert!(rewrite(b"clusters: 3", "https://x", "n").is_err());
    }
}

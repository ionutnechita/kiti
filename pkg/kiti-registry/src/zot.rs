// SPDX-License-Identifier: Apache-2.0
use std::net::IpAddr;
use std::path::PathBuf;

use kiti_container::{BindMount, ContainerSpec, PortMapping, Relabel};
use serde_json::{Value, json};

/// Pinned zot image (multi-arch index digest).
pub const ZOT_IMAGE: &str = "ghcr.io/project-zot/zot:v2.1.24@sha256:d8e106547699efc16c0267d7ff29efd7b17d93ecfc8c3b4d76437c2a690d9030";

/// Port zot listens on inside the container.
pub const ZOT_PORT: u16 = 5000;

/// Host directories mounted into the zot container.
#[derive(Clone, Debug)]
pub struct ZotLayout {
    /// Holds `config.json` and `htpasswd` (mounted read-only).
    pub config_dir: PathBuf,
    /// Holds `tls.crt` and `tls.key` (mounted read-only).
    pub tls_dir: PathBuf,
    /// Image storage (read-write).
    pub data_dir: PathBuf,
}

/// zot `config.json`: TLS on, htpasswd auth required for everything.
pub fn zot_config() -> Value {
    json!({
        "distSpecVersion": "1.1.1",
        "storage": { "rootDirectory": "/var/lib/registry", "gc": true, "dedupe": true },
        "http": {
            "address": "0.0.0.0",
            "port": ZOT_PORT.to_string(),
            "tls": { "cert": "/etc/zot-tls/tls.crt", "key": "/etc/zot-tls/tls.key" },
            "auth": { "htpasswd": { "path": "/etc/zot/htpasswd" } },
            // Accept Docker schema 2 manifests: many upstream images still
            // use them, and mirroring must keep their digests.
            "compat": ["docker2s2"]
        },
        "log": { "level": "info" }
    })
}

/// Container spec for the local registry.
///
/// Runs as `user` (the owner of the workspace, so it can read the 0600 key),
/// read-only root filesystem, no capabilities, published on
/// `listen:port` only.
pub fn zot_container(
    name: &str,
    workspace_id: &str,
    layout: &ZotLayout,
    listen: IpAddr,
    port: u16,
    user: &str,
) -> ContainerSpec {
    ContainerSpec::new(name, ZOT_IMAGE, workspace_id)
        .user(user)
        .cmd(["serve", "/etc/zot/config.json"])
        .publish(PortMapping::tcp(port, ZOT_PORT).on(listen))
        .bind(BindMount::new(&layout.config_dir, "/etc/zot").relabel(Relabel::Private))
        .bind(BindMount::new(&layout.tls_dir, "/etc/zot-tls").relabel(Relabel::Private))
        .bind(
            BindMount::new(&layout.data_dir, "/var/lib/registry")
                .read_write()
                .relabel(Relabel::Private),
        )
        .tmpfs("/tmp")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_requires_tls_and_auth() {
        let c = zot_config();
        assert_eq!(c["http"]["port"], "5000");
        assert!(c["http"]["tls"]["key"].is_string());
        assert!(c["http"]["auth"]["htpasswd"]["path"].is_string());
        assert_eq!(c["http"]["compat"][0], "docker2s2");
    }

    #[test]
    fn container_is_locked_down() {
        let layout = ZotLayout {
            config_dir: "/w/.kiti/registry/config".into(),
            tls_dir: "/w/.kiti/pki/registry".into(),
            data_dir: "/w/.kiti/registry/data".into(),
        };
        let spec = zot_container(
            "kiti-registry-x",
            "x",
            &layout,
            "10.0.0.5".parse().unwrap(),
            9000,
            "1000:1000",
        );
        spec.validate().unwrap();
        let body = serde_json::to_value(spec.create_body().unwrap()).unwrap();
        let host = &body["HostConfig"];
        assert_eq!(host["ReadonlyRootfs"], true);
        assert_eq!(body["User"], "1000:1000");
        assert_eq!(host["PortBindings"]["5000/tcp"][0]["HostIp"], "10.0.0.5");
        assert_eq!(host["PortBindings"]["5000/tcp"][0]["HostPort"], "9000");
    }
}

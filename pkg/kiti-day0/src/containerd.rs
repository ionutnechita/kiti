// SPDX-License-Identifier: Apache-2.0
//! containerd configuration that makes nodes pull through the Day-0
//! registry.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use secrecy::ExposeSecret;

use crate::RegistryAccess;

/// Upstream registries mirrored through the Day-0 registry, with the
/// endpoint containerd falls back to.
pub const MIRRORED_UPSTREAMS: &[(&str, &str)] = &[
    ("docker.io", "https://registry-1.docker.io"),
    ("registry.k8s.io", "https://registry.k8s.io"),
    ("quay.io", "https://quay.io"),
    ("ghcr.io", "https://ghcr.io"),
    ("gcr.io", "https://gcr.io"),
];

/// Where the generated `certs.d` tree is mounted in every node.
pub const CERTS_D: &str = "/etc/containerd/certs.d";

fn toml_str(s: &str) -> String {
    // TOML basic strings use JSON-compatible escapes.
    serde_json::to_string(s).expect("string serializes")
}

/// Files of the containerd `certs.d` tree (relative path → content):
/// the Day-0 registry itself and a mirror entry per upstream. Contains the
/// registry login; write with mode 0600.
pub fn containerd_hosts(access: &RegistryAccess) -> BTreeMap<String, Vec<u8>> {
    let auth = STANDARD.encode(format!(
        "{}:{}",
        access.credentials.username,
        access.credentials.password.expose_secret()
    ));
    let ca_path = |dir: &str| format!("{CERTS_D}/{dir}/ca.crt");
    let host_block = |endpoint: &str, dir: &str, override_path: bool| {
        let mut b = format!(
            "[host.{e}]\n  capabilities = [\"pull\", \"resolve\"]\n",
            e = toml_str(endpoint)
        );
        if override_path {
            b.push_str("  override_path = true\n");
        }
        if access.ca_pem.is_some() {
            let _ = writeln!(b, "  ca = {}", toml_str(&ca_path(dir)));
        }
        let _ = writeln!(
            b,
            "  [host.{e}.header]\n    Authorization = [{a}]",
            e = toml_str(endpoint),
            a = toml_str(&format!("Basic {auth}"))
        );
        b
    };
    let registry = format!("https://{}", access.host);
    let mut files = BTreeMap::new();
    let mut add = |dir: &str, hosts: String| {
        files.insert(format!("{dir}/hosts.toml"), hosts.into_bytes());
        if let Some(ca) = &access.ca_pem {
            files.insert(format!("{dir}/ca.crt"), ca.clone());
        }
    };
    let own_dir = access.host.as_str();
    add(
        own_dir,
        format!(
            "server = {}\n\n{}",
            toml_str(&registry),
            host_block(&registry, own_dir, false)
        ),
    );
    for (upstream, server) in MIRRORED_UPSTREAMS {
        let mirror = format!("{registry}/v2/{upstream}");
        add(
            upstream,
            format!(
                "server = {}\n\n{}",
                toml_str(server),
                host_block(&mirror, upstream, true)
            ),
        );
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiti_registry::Credentials;

    #[test]
    fn hosts_trust_the_registry_and_mirror_upstreams() {
        let access = RegistryAccess {
            host: "10.0.0.1:9000".into(),
            ca_pem: Some(b"PEM".to_vec()),
            credentials: Credentials {
                username: "admin".into(),
                password: "pw".to_owned().into(),
            },
            backend: kiti_api::v1alpha1::RegistryBackend::Zot,
            upstream: crate::Upstream::default(),
        };
        let files = containerd_hosts(&access);
        let own = String::from_utf8(files["10.0.0.1:9000/hosts.toml"].clone()).unwrap();
        assert!(
            own.starts_with("server = \"https://10.0.0.1:9000\""),
            "{own}"
        );
        assert!(own.contains("ca = \"/etc/containerd/certs.d/10.0.0.1:9000/ca.crt\""));
        // base64("admin:pw")
        assert!(own.contains("Authorization = [\"Basic YWRtaW46cHc=\"]"));
        let docker = String::from_utf8(files["docker.io/hosts.toml"].clone()).unwrap();
        assert!(docker.contains("server = \"https://registry-1.docker.io\""));
        assert!(docker.contains("[host.\"https://10.0.0.1:9000/v2/docker.io\"]"));
        assert!(docker.contains("override_path = true"));
        assert_eq!(files["quay.io/ca.crt"], b"PEM");
        assert_eq!(files.len(), 2 * (1 + MIRRORED_UPSTREAMS.len()));
    }
}

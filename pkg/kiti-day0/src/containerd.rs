// SPDX-License-Identifier: Apache-2.0
//! containerd configuration that makes nodes pull through the Day-0
//! registry.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use secrecy::ExposeSecret;

use crate::RegistryAccess;

/// Upstream registries always mirrored through the Day-0 registry, with
/// the endpoint containerd falls back to. Every other registry kiti mirrors
/// images from is added (see [`RegistryAccess::mirrored_upstreams`]).
pub const MIRRORED_UPSTREAMS: &[(&str, &str)] = &[
    ("docker.io", "https://registry-1.docker.io"),
    ("registry.k8s.io", "https://registry.k8s.io"),
    ("quay.io", "https://quay.io"),
    ("ghcr.io", "https://ghcr.io"),
    ("gcr.io", "https://gcr.io"),
];

/// File (below the workspace run dir) listing the upstream registries kiti
/// mirrored images from (JSON array of host names, no secrets).
pub const MIRRORED_REGISTRIES_FILE: &str = "mirrored-registries.json";

/// File next to [`MIRRORED_REGISTRIES_FILE`] listing the registries the
/// cluster's nodes are configured to mirror (same format).
const NODE_REGISTRIES_FILE: &str = "node-registries.json";

/// An upstream registry nodes pull through the Day-0 registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirroredUpstream {
    /// Registry name as in image references (`docker.io`, `nvcr.io`,
    /// `registry.corp:5000`).
    pub host: String,
    /// Where it is reached without the mirror (`https://registry-1.docker.io`).
    pub endpoint: String,
    /// Path prefix of its repositories in the Day-0 registry (the host,
    /// `:` replaced by `_`), as [`crate::mirror_images`] copies them.
    pub prefix: String,
}

impl MirroredUpstream {
    pub fn new(host: &str) -> Self {
        let host = host.to_ascii_lowercase();
        let endpoint = MIRRORED_UPSTREAMS
            .iter()
            .find(|(h, _)| *h == host)
            .map_or_else(|| format!("https://{host}"), |(_, e)| (*e).to_owned());
        Self {
            prefix: host.replace(':', "_").replace(['[', ']'], ""),
            endpoint,
            host,
        }
    }
}

/// The registries recorded in `file` (empty when it is missing or
/// unreadable).
pub(crate) fn recorded_registries(file: &Path) -> BTreeSet<String> {
    std::fs::read(file)
        .ok()
        .and_then(|b| serde_json::from_slice::<BTreeSet<String>>(&b).ok())
        .unwrap_or_default()
}

/// Add `hosts` to `file`; returns those it did not list yet. Steps running
/// in parallel, or two kiti processes, may do this at once: a lock file next
/// to it is held from reading to writing.
pub(crate) fn record_registries(
    file: &Path,
    hosts: &BTreeSet<String>,
) -> Result<BTreeSet<String>, crate::Day0Error> {
    let unlisted = |all: &BTreeSet<String>| hosts.difference(all).cloned().collect();
    let new: BTreeSet<String> = unlisted(&recorded_registries(file));
    if new.is_empty() {
        return Ok(new);
    }
    let _lock = lock_registries(file)?;
    let mut all = recorded_registries(file);
    let new: BTreeSet<String> = unlisted(&all);
    all.extend(new.iter().cloned());
    write_registries(file, &all)?;
    Ok(new)
}

/// Held only for a read and a write, so waiting for it is short.
fn lock_registries(file: &Path) -> Result<std::fs::File, crate::Day0Error> {
    if let Some(dir) = file.parent() {
        kiti_core::fs::ensure_dir(dir, kiti_core::fs::MODE_DIR_PRIVATE)
            .map_err(crate::error::io(dir))?;
    }
    let path = file.with_extension("lock");
    let lock = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(crate::error::io(&path))?;
    lock.lock().map_err(crate::error::io(&path))?;
    Ok(lock)
}

fn write_registries(file: &Path, hosts: &BTreeSet<String>) -> Result<(), crate::Day0Error> {
    if let Some(dir) = file.parent() {
        kiti_core::fs::ensure_dir(dir, kiti_core::fs::MODE_DIR_PRIVATE)
            .map_err(crate::error::io(dir))?;
    }
    let mut data = serde_json::to_vec_pretty(hosts).expect("hosts serialize");
    data.push(b'\n');
    kiti_core::fs::write_atomic(file, &data, kiti_core::fs::MODE_PUBLIC)
        .map_err(crate::error::io(file))
}

impl RegistryAccess {
    /// Registries of [`Self::mirrors`] the cluster's nodes were not
    /// configured for yet, as far as [`Self::record_node_registries`] knows.
    /// It outlives a failed or interrupted run, unlike a comparison with
    /// what was recorded when the run began.
    pub fn registries_new_to_nodes(&self) -> BTreeSet<String> {
        let known = self
            .mirrors_file
            .as_ref()
            .map(|f| recorded_registries(&f.with_file_name(NODE_REGISTRIES_FILE)))
            .unwrap_or_default();
        self.mirrored_upstreams()
            .into_iter()
            .map(|u| u.host)
            .filter(|h| !known.contains(h) && !MIRRORED_UPSTREAMS.iter().any(|(d, _)| d == h))
            .collect()
    }

    /// Record that every node of the cluster is configured for this access.
    pub fn record_node_registries(&self) -> Result<(), crate::Day0Error> {
        match &self.mirrors_file {
            Some(f) => write_registries(&f.with_file_name(NODE_REGISTRIES_FILE), &self.mirrors),
            None => Ok(()),
        }
    }

    /// Whether [`Self::record_node_registries`] left a record.
    pub fn has_node_registries(&self) -> bool {
        self.mirrors_file
            .as_ref()
            .is_some_and(|f| f.with_file_name(NODE_REGISTRIES_FILE).exists())
    }
}

/// Forget which registries the nodes know ([`RegistryAccess::record_node_registries`]):
/// the cluster is gone, or about to be changed.
pub fn forget_node_registries(ws: &kiti_core::Workspace) -> Result<(), crate::Day0Error> {
    let file = ws.run_dir().join(NODE_REGISTRIES_FILE);
    match std::fs::remove_file(&file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(crate::error::io(&file)(e)),
        _ => Ok(()),
    }
}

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
    for up in access.mirrored_upstreams() {
        let mirror = format!("{registry}/v2/{}", up.prefix);
        add(
            &up.host,
            format!(
                "server = {}\n\n{}",
                toml_str(&up.endpoint),
                host_block(&mirror, &up.host, true)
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
            mirrors: ["nvcr.io".to_owned(), "registry.corp:5000".to_owned()].into(),
            mirrors_file: None,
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
        // Every other registry images were mirrored from.
        let nv = String::from_utf8(files["nvcr.io/hosts.toml"].clone()).unwrap();
        assert!(nv.contains("server = \"https://nvcr.io\""), "{nv}");
        assert!(
            nv.contains("[host.\"https://10.0.0.1:9000/v2/nvcr.io\"]"),
            "{nv}"
        );
        let corp = String::from_utf8(files["registry.corp:5000/hosts.toml"].clone()).unwrap();
        assert!(corp.contains("/v2/registry.corp_5000\"]"), "{corp}");
        assert_eq!(files.len(), 2 * (1 + MIRRORED_UPSTREAMS.len() + 2));
    }

    #[test]
    fn registries_are_recorded_once() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("run").join(MIRRORED_REGISTRIES_FILE);
        assert!(recorded_registries(&f).is_empty());
        let hosts: BTreeSet<String> = ["nvcr.io".to_owned(), "quay.io".to_owned()].into();
        assert_eq!(record_registries(&f, &hosts).unwrap(), hosts);
        assert!(record_registries(&f, &hosts).unwrap().is_empty());
        assert_eq!(recorded_registries(&f), hosts);
        let up = MirroredUpstream::new("Docker.io");
        assert_eq!(up.endpoint, "https://registry-1.docker.io");
        assert_eq!(MirroredUpstream::new("h:5000").prefix, "h_5000");
    }

    #[test]
    fn concurrent_records_are_all_kept() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("run").join(MIRRORED_REGISTRIES_FILE);
        std::thread::scope(|s| {
            for t in 0..8 {
                let f = &f;
                s.spawn(move || {
                    for i in 0..20 {
                        record_registries(f, &[format!("r{t}-{i}.example")].into()).unwrap();
                    }
                });
            }
        });
        assert_eq!(recorded_registries(&f).len(), 160);
    }
}

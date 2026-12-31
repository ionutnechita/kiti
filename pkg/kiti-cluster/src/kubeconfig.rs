// SPDX-License-Identifier: Apache-2.0
//! Exporting the cluster's kubeconfig for `kubectl` and friends.
//!
//! The exported entry (cluster, user and context) is named `kiti-<kit>`.
//! Merging replaces only entries of that name; every other cluster, user
//! and context, and unknown top-level keys, are kept.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use kiti_core::fs::{MODE_SECRET, write_atomic};
use serde_norway::{Mapping, Value};

/// Errors exporting a kubeconfig.
#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum KubeconfigError {
    #[error("kubeconfig {what}: {message}")]
    #[diagnostic(code(kiti::cluster::kubeconfig))]
    Invalid { what: String, message: String },

    #[error("cannot write {}", path.display())]
    #[diagnostic(code(kiti::cluster::kubeconfig_io))]
    Io {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Context, cluster and user name of a kit's exported kubeconfig.
pub fn entry_name(kit: &str) -> String {
    format!("kiti-{kit}")
}

fn invalid(what: &str, message: impl Into<String>) -> KubeconfigError {
    KubeconfigError::Invalid {
        what: what.to_owned(),
        message: message.into(),
    }
}

fn named<'a>(doc: &'a Value, list: &str, name: &str) -> Option<&'a Value> {
    doc.get(list)?
        .as_sequence()?
        .iter()
        .find(|e| e.get("name").and_then(Value::as_str) == Some(name))
}

/// A standalone kubeconfig holding only `context` (the current context
/// when `None`) of `source`, with its cluster, user and context renamed to
/// `name` and made current.
pub fn single(source: &str, context: Option<&str>, name: &str) -> Result<Value, KubeconfigError> {
    let what = "source";
    let doc: Value = serde_norway::from_str(source).map_err(|e| invalid(what, e.to_string()))?;
    let ctx_name = match context {
        Some(c) => c.to_owned(),
        None => doc
            .get("current-context")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid(what, "no `current-context`"))?
            .to_owned(),
    };
    let ctx = named(&doc, "contexts", &ctx_name)
        .and_then(|c| c.get("context"))
        .ok_or_else(|| invalid(what, format!("no context `{ctx_name}`")))?;
    let field = |k: &str| {
        ctx.get(k)
            .and_then(Value::as_str)
            .ok_or_else(|| invalid(what, format!("context `{ctx_name}` has no `{k}`")))
    };
    let (cluster_name, user_name) = (field("cluster")?, field("user")?);
    let cluster = named(&doc, "clusters", cluster_name)
        .and_then(|c| c.get("cluster"))
        .ok_or_else(|| invalid(what, format!("no cluster `{cluster_name}`")))?;
    let user = named(&doc, "users", user_name)
        .and_then(|u| u.get("user"))
        .ok_or_else(|| invalid(what, format!("no user `{user_name}`")))?;
    let mut new_ctx = ctx.clone();
    new_ctx["cluster"] = Value::from(name);
    new_ctx["user"] = Value::from(name);
    let entry = |key: &str, v: Value| {
        let mut m = Mapping::new();
        m.insert(Value::from("name"), Value::from(name));
        m.insert(Value::from(key), v);
        Value::Sequence(vec![Value::Mapping(m)])
    };
    let mut out = Mapping::new();
    out.insert("apiVersion".into(), "v1".into());
    out.insert("kind".into(), "Config".into());
    out.insert("clusters".into(), entry("cluster", cluster.clone()));
    out.insert("users".into(), entry("user", user.clone()));
    out.insert("contexts".into(), entry("context", new_ctx));
    out.insert("current-context".into(), Value::from(name));
    Ok(Value::Mapping(out))
}

/// `target` (an existing kubeconfig, or `None`) with the entries of
/// `ours` (from [`single`]) added, replacing entries of the same name, and
/// `ours`' context made current.
pub fn merge(target: Option<&str>, ours: &Value) -> Result<Value, KubeconfigError> {
    let what = "target";
    let mut doc: Value = match target.filter(|t| !t.trim().is_empty()) {
        Some(t) => serde_norway::from_str(t).map_err(|e| invalid(what, e.to_string()))?,
        None => serde_norway::from_str("{apiVersion: v1, kind: Config}").expect("static yaml"),
    };
    let map = doc
        .as_mapping_mut()
        .ok_or_else(|| invalid(what, "not a map"))?;
    for list in ["clusters", "users", "contexts"] {
        let add = ours[list]
            .as_sequence()
            .ok_or_else(|| invalid("export", format!("no `{list}`")))?;
        let slot = map
            .entry(Value::from(list))
            .or_insert_with(|| Value::Sequence(Vec::new()));
        if slot.is_null() {
            *slot = Value::Sequence(Vec::new());
        }
        let items = slot
            .as_sequence_mut()
            .ok_or_else(|| invalid(what, format!("`{list}` is not a list")))?;
        for a in add {
            let n = a.get("name");
            items.retain(|e| e.get("name") != n);
            items.push(a.clone());
        }
    }
    map.insert("current-context".into(), ours["current-context"].clone());
    Ok(doc)
}

/// The file to write for `path`: a kubeconfig is often a symlink (a
/// dotfiles repository, a shared mount), and replacing the link would leave
/// the real file behind. A link in a directory anybody can write to is not
/// followed, as somebody else could have pointed it anywhere; it is replaced.
fn link_target(path: &Path) -> std::io::Result<PathBuf> {
    let mut path = path.to_owned();
    // As many links as the kernel follows.
    for _ in 0..40 {
        // Not a link, or nothing there.
        let Ok(target) = std::fs::read_link(&path) else {
            return Ok(path);
        };
        let dir = path
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        if std::fs::metadata(dir)?.permissions().mode() & 0o002 != 0 {
            return Ok(path);
        }
        path = dir.join(target);
    }
    Err(std::io::Error::other("too many levels of symbolic links"))
}

fn write(path: &Path, doc: &Value) -> Result<(), KubeconfigError> {
    let io = |source| KubeconfigError::Io {
        path: path.to_owned(),
        source,
    };
    let target = link_target(path).map_err(io)?;
    // Only the given path's directories are created, not a dangling link's.
    if target == path
        && let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty())
    {
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    let text = serde_norway::to_string(doc).map_err(|e| invalid("export", e.to_string()))?;
    write_atomic(&target, text.as_bytes(), MODE_SECRET).map_err(io)
}

/// Write `ours` alone to `path` (replaced atomically, mode 0600; a symlink
/// is followed).
pub fn export(path: &Path, ours: &Value) -> Result<(), KubeconfigError> {
    write(path, ours)
}

/// Merge `ours` into the kubeconfig at `path` (created when missing),
/// atomically, mode 0600.
pub fn merge_into(path: &Path, ours: &Value) -> Result<(), KubeconfigError> {
    let current = match std::fs::read_to_string(path) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(source) => {
            return Err(KubeconfigError::Io {
                path: path.to_owned(),
                source,
            });
        }
    };
    write(path, &merge(current.as_deref(), ours)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "apiVersion: v1
kind: Config
clusters:
- name: kind-dev
  cluster: {server: 'https://127.0.0.1:40000', certificate-authority-data: Q0E=}
- name: other
  cluster: {server: 'https://10.0.0.9:6443'}
users:
- name: kind-dev
  user: {client-key-data: S0VZ}
- name: other
  user: {token: t}
contexts:
- name: kind-dev
  context: {cluster: kind-dev, user: kind-dev, namespace: apps}
- name: other
  context: {cluster: other, user: other}
current-context: kind-dev
";

    #[test]
    fn single_picks_one_context_and_renames() {
        let v = single(SRC, None, "kiti-dev").unwrap();
        assert_eq!(v["clusters"].as_sequence().unwrap().len(), 1);
        assert_eq!(v["clusters"][0]["name"], "kiti-dev");
        assert_eq!(
            v["clusters"][0]["cluster"]["server"],
            "https://127.0.0.1:40000"
        );
        assert_eq!(v["users"][0]["user"]["client-key-data"], "S0VZ");
        assert_eq!(v["contexts"][0]["context"]["cluster"], "kiti-dev");
        assert_eq!(v["contexts"][0]["context"]["namespace"], "apps");
        assert_eq!(v["current-context"], "kiti-dev");
        let o = single(SRC, Some("other"), "x").unwrap();
        assert_eq!(o["users"][0]["user"]["token"], "t");
        assert!(single(SRC, Some("nope"), "x").is_err());
        assert!(single("kind: Config", None, "x").is_err());
    }

    #[test]
    fn merge_keeps_other_entries_and_replaces_ours() {
        let ours = single(SRC, None, "kiti-dev").unwrap();
        let first = merge(Some(SRC), &ours).unwrap();
        let again = merge(Some(&serde_norway::to_string(&first).unwrap()), &ours).unwrap();
        for list in ["clusters", "users", "contexts"] {
            let names: Vec<&str> = again[list]
                .as_sequence()
                .unwrap()
                .iter()
                .map(|e| e["name"].as_str().unwrap())
                .collect();
            assert_eq!(names, ["kind-dev", "other", "kiti-dev"], "{list}");
        }
        assert_eq!(again["current-context"], "kiti-dev");
        let fresh = merge(None, &ours).unwrap();
        assert_eq!(fresh["kind"], "Config");
        assert_eq!(fresh["contexts"][0]["name"], "kiti-dev");
    }

    #[test]
    fn files_are_private() {
        let d = tempfile::tempdir().unwrap();
        let ours = single(SRC, None, "kiti-dev").unwrap();
        let p = d.path().join("kube/config");
        merge_into(&p, &ours).unwrap();
        std::fs::write(d.path().join("e"), "").unwrap();
        export(&d.path().join("e"), &ours).unwrap();
        for f in [p, d.path().join("e")] {
            let mode = std::fs::metadata(&f).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{}", f.display());
            let v: Value = serde_norway::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
            assert_eq!(v["current-context"], "kiti-dev");
        }
    }

    #[test]
    fn symlinks_are_followed() {
        use std::os::unix::fs::symlink;
        let d = tempfile::tempdir().unwrap();
        let ours = single(SRC, None, "kiti-dev").unwrap();
        std::fs::create_dir(d.path().join("dots")).unwrap();
        let real = d.path().join("dots/config");
        std::fs::write(&real, SRC).unwrap();
        let link = d.path().join("config");
        symlink("dots/config", &link).unwrap();
        // A link whose file is not there yet: exporting creates it.
        let dangling = d.path().join("admin");
        symlink(d.path().join("dots/admin"), &dangling).unwrap();
        merge_into(&link, &ours).unwrap();
        export(&dangling, &ours).unwrap();
        for (l, f) in [(link, real), (dangling, d.path().join("dots/admin"))] {
            assert!(
                l.symlink_metadata().unwrap().is_symlink(),
                "{}",
                l.display()
            );
            let mode = std::fs::metadata(&f).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{}", f.display());
            assert!(std::fs::read_to_string(&f).unwrap().contains("kiti-dev"));
        }
    }

    #[test]
    fn links_others_can_replace_are_not_followed() {
        let d = tempfile::tempdir().unwrap();
        let ours = single(SRC, None, "kiti-dev").unwrap();
        let shared = d.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o777)).unwrap();
        let victim = d.path().join("victim");
        std::fs::write(&victim, "keep").unwrap();
        let link = shared.join("config");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        export(&link, &ours).unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
        assert!(!link.symlink_metadata().unwrap().is_symlink());
    }
}

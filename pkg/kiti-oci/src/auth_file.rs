// SPDX-License-Identifier: Apache-2.0
//! Registry logins from the user's container auth file.
//!
//! The file is the one `docker login` / `podman login` write:
//! `$REGISTRY_AUTH_FILE`, else `$DOCKER_CONFIG/config.json`, else
//! `~/.docker/config.json`. Only static `auths` entries are read (`auth`,
//! base64 `user:password`, or `username` + `password`). Credential helpers
//! (`credsStore`, `credHelpers`) and identity tokens are not run or used:
//! log in with a static entry, or put the login in the kit.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use secrecy::SecretString;
use serde::Deserialize;

use crate::{Credentials, OciError};

/// The auth file to read, from the environment (`get`) and the home
/// directory; `None` when no candidate exists.
pub fn auth_file_path(
    get: impl Fn(&str) -> Option<String>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    let nonempty = |k: &str| get(k).filter(|v| !v.is_empty());
    if let Some(p) = nonempty("REGISTRY_AUTH_FILE") {
        return Some(PathBuf::from(p));
    }
    let candidate = match nonempty("DOCKER_CONFIG") {
        Some(d) => PathBuf::from(d).join("config.json"),
        None => home?.join(".docker/config.json"),
    };
    candidate.exists().then_some(candidate)
}

#[derive(Deserialize)]
struct AuthFile {
    #[serde(default)]
    auths: HashMap<String, Entry>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(default)]
    auth: Option<String>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<String>,
}

/// Registry name (as in references: `docker.io`, `host:port`) of an
/// `auths` key (`https://index.docker.io/v1/`, `quay.io`, …).
fn registry_key(key: &str) -> String {
    let k = key
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let host = k.split('/').next().unwrap_or(k).to_ascii_lowercase();
    match host.as_str() {
        "index.docker.io" | "registry-1.docker.io" | "registry.hub.docker.com" => {
            crate::DOCKER_HUB.to_owned()
        }
        _ => host,
    }
}

/// Logins of an auth file's `auths`, by registry name. Entries without a
/// usable static login are skipped. `path` is only used in errors.
pub fn parse_auth_file(data: &[u8], path: &Path) -> Result<HashMap<String, Credentials>, OciError> {
    let file: AuthFile = serde_json::from_slice(data).map_err(|e| OciError::AuthFile {
        path: path.to_owned(),
        reason: e.to_string(),
    })?;
    let mut out = HashMap::new();
    for (key, e) in file.auths {
        let login = match (
            e.auth.as_deref().filter(|a| !a.is_empty()),
            e.username,
            e.password,
        ) {
            (Some(a), _, _) => base64::engine::general_purpose::STANDARD
                .decode(a.trim())
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
                .and_then(|s| s.split_once(':').map(|(u, p)| (u.to_owned(), p.to_owned()))),
            (None, Some(u), Some(p)) => Some((u, p)),
            _ => None,
        };
        let Some((user, password)) = login.filter(|(u, _)| !u.is_empty()) else {
            tracing::debug!(registry = %registry_key(&key), "auth file entry without a static login; skipped");
            continue;
        };
        out.insert(
            registry_key(&key),
            Credentials::new(user, SecretString::from(password)),
        );
    }
    Ok(out)
}

/// Read and parse the auth file at `path`.
pub fn load_auth_file(path: &Path) -> Result<HashMap<String, Credentials>, OciError> {
    let data = std::fs::read(path).map_err(|e| OciError::AuthFile {
        path: path.to_owned(),
        reason: e.to_string(),
    })?;
    parse_auth_file(&data, path)
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret;

    use super::*;

    #[test]
    fn parses_static_logins() {
        let b64 = base64::engine::general_purpose::STANDARD.encode("alice:pa:ss");
        let json = format!(
            r#"{{"auths": {{
                "https://index.docker.io/v1/": {{"auth": "{b64}"}},
                "registry.example:5000": {{"username": "bob", "password": "pw"}},
                "ghcr.io": {{"identitytoken": "x"}},
                "quay.io": {{}}
            }}, "credsStore": "desktop"}}"#
        );
        let m = parse_auth_file(json.as_bytes(), Path::new("c.json")).unwrap();
        assert_eq!(m.len(), 2);
        let hub = &m["docker.io"];
        assert_eq!(hub.username, "alice");
        assert_eq!(hub.password.expose_secret(), "pa:ss");
        assert_eq!(m["registry.example:5000"].username, "bob");
        assert!(parse_auth_file(b"{\"auths\": 1}", Path::new("c.json")).is_err());
    }

    #[test]
    fn file_selection() {
        let d = tempfile::tempdir().unwrap();
        let env = |k: &str| (k == "REGISTRY_AUTH_FILE").then(|| "/x/auth.json".to_owned());
        assert_eq!(
            auth_file_path(env, None),
            Some(PathBuf::from("/x/auth.json"))
        );
        assert_eq!(auth_file_path(|_| None, Some(d.path())), None);
        std::fs::create_dir(d.path().join(".docker")).unwrap();
        std::fs::write(d.path().join(".docker/config.json"), "{}").unwrap();
        assert_eq!(
            auth_file_path(|_| None, Some(d.path())),
            Some(d.path().join(".docker/config.json"))
        );
        let dc = |k: &str| (k == "DOCKER_CONFIG").then(|| "/nonexistent".to_owned());
        assert_eq!(auth_file_path(dc, Some(d.path())), None);
    }
}

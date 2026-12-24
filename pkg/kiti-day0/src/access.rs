// SPDX-License-Identifier: Apache-2.0
//! How later phases reach the registry `init` set up (or the external one).

use std::collections::HashMap;
use std::fmt;
use std::net::IpAddr;
use std::path::Path;

use kiti_api::v1alpha1::{Kit, RegistryBackend};
use kiti_artifact::{DownloaderOptions, ExplicitProxy};
use kiti_config::LoadedKit;
use kiti_core::Workspace;
use kiti_pki::Pki;
use kiti_registry::Credentials;

use crate::error::io;
use crate::{Day0Error, Day0State};

/// Address, trust and login of the registry nodes pull from.
#[derive(Clone)]
pub struct RegistryAccess {
    /// `host:port`, no scheme (IPv6 hosts bracketed).
    pub host: String,
    /// PEM bundle to trust for this registry; `None` means system roots.
    pub ca_pem: Option<Vec<u8>>,
    pub credentials: Credentials,
    /// Which registry it is (Harbor needs projects before pushes).
    pub backend: RegistryBackend,
    /// How kiti reaches the internet from the Day-0 host.
    pub upstream: Upstream,
}

impl fmt::Debug for RegistryAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegistryAccess")
            .field("host", &self.host)
            .field("ca_pem", &self.ca_pem.as_ref().map(Vec::len))
            .field("credentials", &self.credentials)
            .field("backend", &self.backend)
            .field("upstream", &self.upstream)
            .finish()
    }
}

/// Proxy and source-registry logins for traffic leaving the Day-0 host.
#[derive(Clone, Default)]
pub struct Upstream {
    /// The kit's `spec.host.proxy`, resolved; `None` honours the
    /// environment (`HTTPS_PROXY`, …).
    pub proxy: Option<ExplicitProxy>,
    /// Logins for source registries by registry name (`docker.io`):
    /// `spec.registry.upstream` over the user's container auth file.
    pub credentials: HashMap<String, kiti_oci::Credentials>,
}

impl fmt::Debug for Upstream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut logins: Vec<&String> = self.credentials.keys().collect();
        logins.sort();
        f.debug_struct("Upstream")
            .field("proxy", &self.proxy)
            .field("credentials_for", &logins)
            .finish()
    }
}

impl RegistryAccess {
    /// Download options honouring the kit's proxy; the registry is always
    /// reached directly.
    pub fn downloader_options(&self) -> DownloaderOptions {
        DownloaderOptions {
            proxy: crate::proxy::proxy_config(self.upstream.proxy.as_ref()),
            no_proxy: vec![self.host.clone()],
            ..DownloaderOptions::default()
        }
    }
}

/// Download options for the kit `kit` (whose file is in `base_dir`) when
/// no [`RegistryAccess`] is at hand: the kit's proxy (if any) with the
/// Day-0 host and registry known so far bypassed. Never generates anything.
pub fn download_options(kit: &Kit, base_dir: &Path) -> Result<DownloaderOptions, Day0Error> {
    let ws = Workspace::new(base_dir);
    let state = Day0State::load(&ws.run_dir())?;
    let host = kit
        .spec
        .host
        .address
        .or(state.as_ref().map(|s| s.host_address));
    let registry = state.as_ref().map(|s| s.registry.as_str());
    let proxy = crate::proxy::resolve_kit_proxy(kit, base_dir, host, registry)?;
    Ok(DownloaderOptions {
        proxy: crate::proxy::proxy_config(proxy.as_ref()),
        no_proxy: registry.map(ToOwned::to_owned).into_iter().collect(),
        ..DownloaderOptions::default()
    })
}

/// Source-registry logins: the user's auth file, overridden by the kit's
/// `spec.registry.upstream`. Only `docker login`-style static entries are
/// read from the file (see [`kiti_oci::load_auth_file`]).
pub fn upstream_credentials(
    loaded: &LoadedKit,
) -> Result<HashMap<String, kiti_oci::Credentials>, Day0Error> {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let file = kiti_oci::auth_file_path(|k| std::env::var(k).ok(), home.as_deref());
    upstream_credentials_from(loaded, file.as_deref())
}

fn upstream_credentials_from(
    loaded: &LoadedKit,
    auth_file: Option<&Path>,
) -> Result<HashMap<String, kiti_oci::Credentials>, Day0Error> {
    let mut out = match auth_file {
        Some(p) => {
            let m = kiti_oci::load_auth_file(p)?;
            tracing::debug!(file = %p.display(), registries = m.len(), "registry auth file");
            m
        }
        None => HashMap::new(),
    };
    for u in &loaded.kit.spec.registry.upstream {
        let password = u.password.resolve(&loaded.base_dir)?;
        out.insert(
            u.host.to_ascii_lowercase(),
            kiti_oci::Credentials::new(u.username.clone(), password),
        );
    }
    Ok(out)
}

fn upstream(
    loaded: &LoadedKit,
    host: Option<IpAddr>,
    registry: &str,
) -> Result<Upstream, Day0Error> {
    Ok(Upstream {
        proxy: crate::proxy::resolve_proxy(loaded, host, Some(registry))?,
        credentials: upstream_credentials(loaded)?,
    })
}

/// The registry of `loaded`. For a local registry, `kiti init` must have
/// run in this workspace.
pub fn registry_access(loaded: &LoadedKit) -> Result<RegistryAccess, Day0Error> {
    let ws = Workspace::new(&loaded.base_dir);
    let reg = &loaded.kit.spec.registry;
    let (credentials, _, _) = crate::init::registry_credentials(loaded, &ws)?;
    if reg.backend == RegistryBackend::External {
        let url = reg
            .url
            .as_ref()
            .ok_or(Day0Error::Unsupported("an external registry without `url`"))?;
        let host = match (url.host_str(), url.port_or_known_default()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_owned(),
            (None, _) => return Err(Day0Error::Unsupported("a registry `url` without a host")),
        };
        let ca_pem = match &reg.ca_file {
            Some(p) => {
                let p = loaded.base_dir.join(p);
                Some(std::fs::read(&p).map_err(io(&p))?)
            }
            None => None,
        };
        let upstream = upstream(loaded, loaded.kit.spec.host.address, &host)?;
        return Ok(RegistryAccess {
            host,
            ca_pem,
            credentials,
            backend: reg.backend,
            upstream,
        });
    }
    let state = Day0State::load(&ws.run_dir())?.ok_or(Day0Error::NotInitialized)?;
    // The current CA, plus the previous one during a rotation, so nodes
    // keep trusting the registry whichever CA signed its certificate.
    let ca = Pki::for_workspace(&ws)
        .trust_bundle()?
        .ok_or(Day0Error::NotInitialized)?;
    let upstream = upstream(loaded, Some(state.host_address), &state.registry)?;
    Ok(RegistryAccess {
        host: state.registry,
        ca_pem: Some(ca.into_bytes()),
        credentials,
        backend: reg.backend,
        upstream,
    })
}

/// Like [`registry_access`], but read-only: `None` when `kiti init` has not
/// set the registry up yet (no state, CA or stored password). Never
/// generates a password.
pub fn existing_registry_access(loaded: &LoadedKit) -> Result<Option<RegistryAccess>, Day0Error> {
    let ws = Workspace::new(&loaded.base_dir);
    let reg = &loaded.kit.spec.registry;
    if reg.password.is_none() && !crate::init::password_store(&ws).exists() {
        return Ok(None);
    }
    if Day0State::load(&ws.run_dir())?.is_none() {
        return Ok(None);
    }
    match registry_access(loaded) {
        Ok(a) => Ok(Some(a)),
        Err(Day0Error::NotInitialized) => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_access_is_read_only() {
        let d = tempfile::tempdir().unwrap();
        let kit: kiti_api::v1alpha1::Kit = serde_json::from_value(serde_json::json!({
            "apiVersion": "kiti.dev/v1alpha1", "kind": "Kit", "metadata": {"name": "t"},
            "spec": {"cluster": {"provider": "kind"}}
        }))
        .unwrap();
        let loaded = LoadedKit {
            kit,
            base_dir: d.path().to_owned(),
            sources: Vec::new(),
        };
        assert!(existing_registry_access(&loaded).unwrap().is_none());
        // Nothing was generated.
        assert!(!d.path().join(".kiti").exists());
    }

    #[test]
    fn kit_logins_override_the_auth_file() {
        use secrecy::ExposeSecret;
        let d = tempfile::tempdir().unwrap();
        let auth = d.path().join("auth.json");
        std::fs::write(
            &auth,
            r#"{"auths": {"https://index.docker.io/v1/": {"username": "file", "password": "f"},
                          "quay.io": {"username": "q", "password": "qq"}}}"#,
        )
        .unwrap();
        std::fs::write(d.path().join("hub"), "kitpw\n").unwrap();
        let kit: kiti_api::v1alpha1::Kit = serde_json::from_value(serde_json::json!({
            "apiVersion": "kiti.dev/v1alpha1", "kind": "Kit", "metadata": {"name": "t"},
            "spec": {"cluster": {"provider": "kind"},
                     "registry": {"upstream": [{"host": "docker.io", "username": "kit", "password": {"file": "hub"}}]}}
        }))
        .unwrap();
        let loaded = LoadedKit {
            kit,
            base_dir: d.path().to_owned(),
            sources: Vec::new(),
        };
        let m = upstream_credentials_from(&loaded, Some(&auth)).unwrap();
        assert_eq!(m["docker.io"].username, "kit");
        assert_eq!(m["docker.io"].password.expose_secret(), "kitpw");
        assert_eq!(m["quay.io"].username, "q");
        let dbg = format!(
            "{:?}",
            Upstream {
                proxy: None,
                credentials: m
            }
        );
        assert!(!dbg.contains("kitpw") && !dbg.contains("qq"), "{dbg}");
    }
}

// SPDX-License-Identifier: Apache-2.0
//! How later phases reach the registry `init` set up (or the external one).

use std::fmt;

use kiti_api::v1alpha1::RegistryBackend;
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
}

impl fmt::Debug for RegistryAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegistryAccess")
            .field("host", &self.host)
            .field("ca_pem", &self.ca_pem.as_ref().map(Vec::len))
            .field("credentials", &self.credentials)
            .finish()
    }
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
        return Ok(RegistryAccess {
            host,
            ca_pem,
            credentials,
        });
    }
    let state = Day0State::load(&ws.run_dir())?.ok_or(Day0Error::NotInitialized)?;
    let ca = Pki::for_workspace(&ws)
        .load_ca()?
        .ok_or(Day0Error::NotInitialized)?;
    Ok(RegistryAccess {
        host: state.registry,
        ca_pem: Some(ca.cert_pem().as_bytes().to_vec()),
        credentials,
    })
}

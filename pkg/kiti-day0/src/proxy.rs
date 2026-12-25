// SPDX-License-Identifier: Apache-2.0
//! The kit's outbound proxy (`spec.host.proxy`): resolved for kiti's own
//! clients on the Day-0 host, and rendered for nodes.
//!
//! The no-proxy list always holds localhost, the Day-0 host and registry,
//! every node address and the cluster networks, so traffic that must stay
//! local never goes through the proxy.

use std::fmt::Write as _;
use std::net::IpAddr;

use kiti_api::v1alpha1::{Cluster, Kit};
use kiti_artifact::{ExplicitProxy, ProxyConfig};
use kiti_config::LoadedKit;
use secrecy::{ExposeSecret, SecretString};
use url::Url;

use crate::Day0Error;

/// Destinations that must never go through the proxy, for `kit`, a Day-0
/// host at `host` and the registry at `registry` (`host[:port]`), followed
/// by the kit's own `noProxy` entries. Deduplicated, in a stable order.
pub fn no_proxy_list(kit: &Kit, host: Option<IpAddr>, registry: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: String| {
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    };
    for s in ["localhost", "127.0.0.1", "::1", ".svc", ".cluster.local"] {
        push(s.to_owned());
    }
    if let Some(h) = host {
        push(h.to_string());
    }
    if let Some(r) = registry {
        push(host_part(r).to_owned());
    }
    for n in &kit.spec.nodes {
        push(n.address.to_string());
    }
    let net = match &kit.spec.cluster {
        Cluster::Kind(c) => Some(&c.network),
        Cluster::Rke2(c) => Some(&c.network),
        Cluster::Kubeadm(c) => Some(&c.network),
        Cluster::Capi(c) => Some(&c.network),
        Cluster::Existing(_) | Cluster::Plugin(_) => None,
    };
    if let Some(n) = net {
        push(n.pod_cidr.clone());
        push(n.service_cidr.clone());
    }
    match &kit.spec.cluster {
        Cluster::Kubeadm(c) => {
            if let Some(vip) = c.control_plane_endpoint {
                push(vip.to_string());
            }
        }
        Cluster::Capi(c) => push(c.control_plane_endpoint.to_string()),
        _ => {}
    }
    if let Some(p) = &kit.spec.host.proxy {
        for s in &p.no_proxy {
            push(s.trim().to_owned());
        }
    }
    out
}

fn host_part(r: &str) -> &str {
    if let Some(rest) = r.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    match r.rsplit_once(':') {
        Some((h, p)) if p.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => r,
    }
}

/// The kit's proxy with its password read, or `None` without
/// `spec.host.proxy` (kiti then honours `HTTPS_PROXY` & co. on the host).
pub fn resolve_proxy(
    loaded: &LoadedKit,
    host: Option<IpAddr>,
    registry: Option<&str>,
) -> Result<Option<ExplicitProxy>, Day0Error> {
    resolve_kit_proxy(&loaded.kit, &loaded.base_dir, host, registry)
}

pub(crate) fn resolve_kit_proxy(
    kit: &Kit,
    base_dir: &std::path::Path,
    host: Option<IpAddr>,
    registry: Option<&str>,
) -> Result<Option<ExplicitProxy>, Day0Error> {
    let Some(p) = &kit.spec.host.proxy else {
        return Ok(None);
    };
    let password = match &p.password {
        Some(s) => Some(s.resolve(base_dir)?),
        None => None,
    };
    Ok(Some(ExplicitProxy {
        http: p.http.clone(),
        https: p.https.clone(),
        no_proxy: no_proxy_list(kit, host, registry),
        username: p.username.clone(),
        password,
    }))
}

/// Client proxy configuration for an optional kit proxy.
pub fn proxy_config(proxy: Option<&ExplicitProxy>) -> ProxyConfig {
    proxy.map_or(ProxyConfig::Env, |p| ProxyConfig::Explicit(p.clone()))
}

/// Proxy settings rendered for a node. Both carry the proxy login when the
/// kit has one: write them with mode 0600.
#[derive(Debug)]
pub struct NodeProxyFiles {
    /// `KEY="value"` lines (`HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY` and the
    /// lowercase forms): `/etc/default/rke2-server`, `/etc/default/rke2-agent`
    /// or any systemd `EnvironmentFile=`.
    pub environment: SecretString,
    /// A systemd drop-in (`[Service]` + `Environment=` lines) for
    /// `containerd.service`, `kubelet.service` or `rke2-*.service`, e.g.
    /// `/etc/systemd/system/containerd.service.d/http-proxy.conf`.
    pub systemd_dropin: SecretString,
}

/// The proxy environment (`HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY`, each
/// also in lowercase) for `proxy`, logins inside the URLs. For child
/// processes such as `kind`, which hands it on to its node containers.
pub fn proxy_env(proxy: &ExplicitProxy) -> Vec<(String, SecretString)> {
    let with_login = |u: &Url| -> String {
        let mut u = u.clone();
        if let Some(user) = &proxy.username {
            // `url` percent-encodes the rest but takes `%` as an escape.
            let esc = |s: &str| s.replace('%', "%25");
            // Cannot fail for http(s) URLs.
            let _ = u.set_username(&esc(user));
            let pw = proxy.password.as_ref().map(|p| esc(p.expose_secret()));
            let _ = u.set_password(pw.as_deref());
        }
        u.to_string()
    };
    let mut vars: Vec<(&str, String)> = Vec::new();
    if let Some(u) = &proxy.http {
        vars.push(("HTTP_PROXY", with_login(u)));
    }
    if let Some(u) = &proxy.https {
        vars.push(("HTTPS_PROXY", with_login(u)));
    }
    vars.push(("NO_PROXY", proxy.no_proxy.join(",")));
    vars.iter()
        .flat_map(|(k, v)| {
            [
                ((*k).to_owned(), SecretString::from(v.clone())),
                (k.to_lowercase(), SecretString::from(v.clone())),
            ]
        })
        .collect()
}

/// Render `proxy` (from [`resolve_proxy`]) for nodes.
pub fn node_proxy_files(proxy: &ExplicitProxy) -> NodeProxyFiles {
    let quote = |v: &str| v.replace('\\', "\\\\").replace('"', "\\\"");
    let mut env = String::new();
    let mut unit = String::from("[Service]\n");
    for (k, v) in proxy_env(proxy) {
        let v = quote(v.expose_secret());
        let _ = writeln!(env, "{k}=\"{v}\"");
        // systemd expands `%` specifiers in unit files.
        let _ = writeln!(unit, "Environment=\"{k}={}\"", v.replace('%', "%%"));
    }
    NodeProxyFiles {
        environment: SecretString::from(env),
        systemd_dropin: SecretString::from(unit),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kit() -> Kit {
        serde_json::from_value(serde_json::json!({
            "apiVersion": "kiti.dev/v1alpha1", "kind": "Kit", "metadata": {"name": "t"},
            "spec": {
                "host": {"proxy": {"https": "http://proxy.corp:3128", "noProxy": [".corp", "10.0.0.5"],
                                   "username": "bob", "password": {"env": "P"}}},
                "nodes": [{"name": "n1", "address": "10.0.0.5", "roles": ["control-plane"]}],
                "cluster": {"provider": "rke2"}
            }
        }))
        .unwrap()
    }

    #[test]
    fn no_proxy_holds_local_destinations_once() {
        let k = kit();
        let l = no_proxy_list(&k, Some("10.0.0.1".parse().unwrap()), Some("10.0.0.1:9000"));
        assert_eq!(
            l,
            [
                "localhost",
                "127.0.0.1",
                "::1",
                ".svc",
                ".cluster.local",
                "10.0.0.1",
                "10.0.0.5",
                "10.42.0.0/16",
                "10.43.0.0/16",
                ".corp"
            ]
        );
        assert_eq!(host_part("[fd00::1]:9000"), "fd00::1");
    }

    #[test]
    fn node_files_escape_and_carry_login() {
        let p = ExplicitProxy {
            https: Some("http://proxy.corp:3128".parse().unwrap()),
            no_proxy: vec!["localhost".into(), "10.0.0.1".into()],
            username: Some("bob".into()),
            password: Some(SecretString::from("p@ss%\"w".to_owned())),
            ..ExplicitProxy::default()
        };
        let f = node_proxy_files(&p);
        let env = f.environment.expose_secret();
        assert!(
            env.contains("HTTPS_PROXY=\"http://bob:p%40ss%25%22w@proxy.corp:3128/\"\n"),
            "{env}"
        );
        assert!(env.contains("no_proxy=\"localhost,10.0.0.1\"\n"));
        assert!(!env.contains("HTTP_PROXY="));
        let unit = f.systemd_dropin.expose_secret();
        assert!(unit.starts_with("[Service]\n"));
        assert!(
            unit.contains(
                "Environment=\"https_proxy=http://bob:p%%40ss%%25%%22w@proxy.corp:3128/\"\n"
            ),
            "{unit}"
        );
    }
}

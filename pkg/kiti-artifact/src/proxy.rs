// SPDX-License-Identifier: Apache-2.0
//! Proxy selection shared by the download and registry clients.
//!
//! Automatic environment detection in reqwest is always replaced by explicit
//! proxies, so that the caller's `no_proxy` hosts (the local registry, node
//! networks) are bypassed whatever the environment says.

use std::fmt;

use secrecy::{ExposeSecret, SecretString};
use url::Url;

use crate::redact_url;

/// How a client reaches the network through proxies.
#[derive(Clone, Default, PartialEq)]
pub enum ProxyConfig {
    /// Honour `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` / `NO_PROXY`
    /// (either case), plus the client's own no-proxy hosts.
    #[default]
    Env,
    /// Never use a proxy.
    Direct,
    /// Use this proxy for every scheme.
    Url(Url),
    /// Proxies per target scheme, with an optional login (the kit's
    /// `spec.host.proxy`).
    Explicit(ExplicitProxy),
}

impl fmt::Debug for ProxyConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Env => f.write_str("Env"),
            Self::Direct => f.write_str("Direct"),
            Self::Url(u) => write!(f, "Url({})", redact_url(u)),
            Self::Explicit(p) => f.debug_tuple("Explicit").field(p).finish(),
        }
    }
}

/// Explicit proxies. URLs carry no user info; the login is separate.
#[derive(Clone, Default)]
pub struct ExplicitProxy {
    /// Proxy for `http://` targets.
    pub http: Option<Url>,
    /// Proxy for `https://` targets.
    pub https: Option<Url>,
    /// Hosts, domains (`.corp`) and CIDRs reached directly.
    pub no_proxy: Vec<String>,
    /// Basic-auth login for the proxy.
    pub username: Option<String>,
    pub password: Option<SecretString>,
}

impl PartialEq for ExplicitProxy {
    fn eq(&self, o: &Self) -> bool {
        self.http == o.http
            && self.https == o.https
            && self.no_proxy == o.no_proxy
            && self.username == o.username
            && self.password.as_ref().map(ExposeSecret::expose_secret)
                == o.password.as_ref().map(ExposeSecret::expose_secret)
    }
}

impl fmt::Debug for ExplicitProxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExplicitProxy")
            .field("http", &self.http.as_ref().map(redact_url))
            .field("https", &self.https.as_ref().map(redact_url))
            .field("no_proxy", &self.no_proxy)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// The proxies a client ends up with.
#[derive(Debug, PartialEq, Eq)]
struct Plan {
    https: Option<String>,
    http: Option<String>,
    no_proxy: Vec<String>,
}

fn plan(
    cfg: &ProxyConfig,
    extra_no_proxy: &[String],
    env: impl Fn(&str) -> Option<String>,
) -> Option<Plan> {
    let get = |names: &[&str]| {
        names
            .iter()
            .find_map(|n| env(n).filter(|v| !v.trim().is_empty()))
            .map(|v| v.trim().to_owned())
    };
    let (https, http, mut no_proxy) = match cfg {
        ProxyConfig::Direct => return None,
        ProxyConfig::Url(u) => (Some(u.to_string()), Some(u.to_string()), Vec::new()),
        ProxyConfig::Explicit(p) => (
            p.https.as_ref().map(ToString::to_string),
            p.http.as_ref().map(ToString::to_string),
            p.no_proxy.clone(),
        ),
        ProxyConfig::Env => {
            let all = get(&["ALL_PROXY", "all_proxy"]);
            let no: Vec<String> = get(&["NO_PROXY", "no_proxy"])
                .map(|v| {
                    v.split(',')
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            (
                get(&["HTTPS_PROXY", "https_proxy"]).or_else(|| all.clone()),
                get(&["HTTP_PROXY", "http_proxy"]).or(all),
                no,
            )
        }
    };
    for h in extra_no_proxy {
        no_proxy.push(host_without_port(h).to_owned());
    }
    (https.is_some() || http.is_some()).then_some(Plan {
        https,
        http,
        no_proxy,
    })
}

/// Configure `builder` for `cfg`; `extra_no_proxy` (`host[:port]`, CIDRs,
/// domains) is always reached directly. `env` looks up environment
/// variables (for [`ProxyConfig::Env`]). The error is a reason suitable for
/// messages (no URL).
pub fn configure_proxy(
    builder: reqwest::ClientBuilder,
    cfg: &ProxyConfig,
    extra_no_proxy: &[String],
    env: impl Fn(&str) -> Option<String>,
) -> Result<reqwest::ClientBuilder, String> {
    let mut builder = builder.no_proxy();
    let Some(plan) = plan(cfg, extra_no_proxy, env) else {
        return Ok(builder);
    };
    let login = match cfg {
        ProxyConfig::Explicit(p) => p.username.as_ref().map(|u| {
            (
                u.clone(),
                p.password
                    .as_ref()
                    .map(|s| s.expose_secret().to_owned())
                    .unwrap_or_default(),
            )
        }),
        _ => None,
    };
    let bad = |e: reqwest::Error| e.without_url().to_string();
    let no_proxy = reqwest::NoProxy::from_string(&plan.no_proxy.join(","));
    let finish = |mut p: reqwest::Proxy, no: Option<reqwest::NoProxy>| {
        if let Some((u, pw)) = &login {
            p = p.basic_auth(u, pw);
        }
        p.no_proxy(no)
    };
    if let Some(p) = &plan.https {
        builder = builder.proxy(finish(
            reqwest::Proxy::https(p.as_str()).map_err(bad)?,
            no_proxy.clone(),
        ));
    }
    if let Some(p) = &plan.http {
        builder = builder.proxy(finish(
            reqwest::Proxy::http(p.as_str()).map_err(bad)?,
            no_proxy,
        ));
    }
    Ok(builder)
}

fn host_without_port(h: &str) -> &str {
    if let Some(rest) = h.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    match h.rsplit_once(':') {
        Some((host, port)) if port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_from_env() {
        let env = |k: &str| match k {
            "https_proxy" => Some("http://proxy:3128".to_owned()),
            "NO_PROXY" => Some("10.0.0.0/8, .corp".to_owned()),
            _ => None,
        };
        let extra = [
            "registry.local:9000".to_owned(),
            "[fd00::1]:9000".to_owned(),
        ];
        let p = plan(&ProxyConfig::Env, &extra, env).unwrap();
        assert_eq!(p.https.as_deref(), Some("http://proxy:3128"));
        assert_eq!(p.http, None);
        assert_eq!(
            p.no_proxy,
            ["10.0.0.0/8", ".corp", "registry.local", "fd00::1"]
        );
        assert!(plan(&ProxyConfig::Env, &[], |_| None).is_none());
        assert!(plan(&ProxyConfig::Direct, &[], env).is_none());
    }

    #[test]
    fn explicit_ignores_env_and_hides_login() {
        let cfg = ProxyConfig::Explicit(ExplicitProxy {
            https: Some("http://proxy.corp:3128".parse().unwrap()),
            no_proxy: vec![".corp".into()],
            username: Some("bob".into()),
            password: Some(SecretString::from("s3cret".to_owned())),
            ..ExplicitProxy::default()
        });
        let env = |_: &str| Some("http://other:1".to_owned());
        let p = plan(&cfg, &["10.0.0.1:9000".into()], env).unwrap();
        assert_eq!(p.https.as_deref(), Some("http://proxy.corp:3128/"));
        assert_eq!(p.http, None);
        assert_eq!(p.no_proxy, [".corp", "10.0.0.1"]);
        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("s3cret"), "{dbg}");
        assert!(configure_proxy(reqwest::Client::builder(), &cfg, &[], env).is_ok());
    }
}

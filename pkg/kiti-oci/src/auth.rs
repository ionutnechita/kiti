// SPDX-License-Identifier: Apache-2.0
//! Registry authentication: credentials, `WWW-Authenticate` challenges and
//! the bearer-token cache.
//!
//! The first request to a registry goes out anonymously. A `401` carries a
//! challenge; kiti remembers the scheme per registry and from then on
//! authenticates up front: `Basic` sends the credentials, `Bearer` fetches a
//! token from the challenge's realm for the request's scope (with the
//! credentials, if any, as basic auth; anonymously otherwise) and caches it
//! per registry and scope until shortly before it expires. A `401` on an
//! authenticated request drops the cached token and retries once.

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use secrecy::{ExposeSecret as _, SecretString};

/// Credentials for one registry.
#[derive(Clone)]
pub struct Credentials {
    pub username: String,
    pub password: SecretString,
}

impl Credentials {
    pub fn new(username: impl Into<String>, password: SecretString) -> Self {
        Self {
            username: username.into(),
            password,
        }
    }

    /// Mask the password in output. Of a key file (a JSON object, as with
    /// the user `_json_key`) that is the private key: its other lines are
    /// ordinary text.
    pub(crate) fn mask(&self) {
        let file: Option<serde_json::Map<String, serde_json::Value>> =
            serde_json::from_str(self.password.expose_secret()).ok();
        match file.as_ref().and_then(|f| f.get("private_key")?.as_str()) {
            Some(key) => kiti_core::redact::register(&SecretString::from(key)),
            None => kiti_core::redact::register(&self.password),
        }
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// A parsed `WWW-Authenticate` challenge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Challenge {
    Basic,
    Bearer {
        realm: String,
        service: Option<String>,
        scope: Option<String>,
    },
}

impl Challenge {
    /// Parse one `WWW-Authenticate` header value. Several challenges in one
    /// value are allowed; `Bearer` is preferred over `Basic`. Unknown schemes
    /// and a `Bearer` without `realm` yield `None`.
    pub fn parse(header: &str) -> Option<Self> {
        let mut found = None;
        for (scheme, params) in split_challenges(header) {
            if scheme.eq_ignore_ascii_case("bearer") {
                let get = |k: &str| {
                    params
                        .iter()
                        .find(|(n, _)| n.eq_ignore_ascii_case(k))
                        .map(|(_, v)| v.clone())
                };
                if let Some(realm) = get("realm") {
                    return Some(Self::Bearer {
                        realm,
                        service: get("service"),
                        scope: get("scope"),
                    });
                }
            } else if scheme.eq_ignore_ascii_case("basic") {
                found = Some(Self::Basic);
            }
        }
        found
    }
}

/// `scheme k=v, k="v", scheme2 k=v` → `[(scheme, [(k, v)])]`.
#[allow(clippy::many_single_char_names)] // a small byte-level tokenizer
fn split_challenges(s: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut out: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    let skip_ws = |i: &mut usize| {
        while *i < b.len() && (b[*i] == b' ' || b[*i] == b'\t' || b[*i] == b',') {
            *i += 1;
        }
    };
    loop {
        skip_ws(&mut i);
        if i >= b.len() {
            break;
        }
        // A token: either a scheme or a parameter name.
        let start = i;
        while i < b.len() && !matches!(b[i], b' ' | b'\t' | b',' | b'=') {
            i += 1;
        }
        let token = s[start..i].to_owned();
        let mut j = i;
        while j < b.len() && (b[j] == b' ' || b[j] == b'\t') {
            j += 1;
        }
        if j < b.len() && b[j] == b'=' && !out.is_empty() {
            // Parameter of the current challenge.
            i = j + 1;
            while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
                i += 1;
            }
            let value = if i < b.len() && b[i] == b'"' {
                i += 1;
                let mut v = String::new();
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' && i + 1 < b.len() {
                        i += 1;
                    }
                    let ch = s[i..].chars().next().unwrap_or('\0');
                    v.push(ch);
                    i += ch.len_utf8();
                }
                i += 1; // closing quote
                v
            } else {
                let vs = i;
                while i < b.len() && b[i] != b',' && b[i] != b' ' {
                    i += 1;
                }
                s[vs..i].to_owned()
            };
            if let Some(last) = out.last_mut() {
                last.1.push((token, value));
            }
        } else if token.is_empty() {
            i += 1;
        } else {
            out.push((token, Vec::new()));
        }
    }
    out
}

/// Access a request needs, e.g. `repository:library/nginx:pull`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Scope(pub(crate) Vec<String>);

impl Scope {
    pub(crate) fn pull(repo: &str) -> Self {
        Self(vec![format!("repository:{repo}:pull")])
    }

    pub(crate) fn push(repo: &str) -> Self {
        Self(vec![format!("repository:{repo}:pull,push")])
    }

    /// Push to `repo` and pull from `from` (cross-repository mount).
    pub(crate) fn mount(repo: &str, from: &str) -> Self {
        let mut s = Self::push(repo);
        s.0.push(format!("repository:{from}:pull"));
        s
    }

    pub(crate) fn catalog() -> Self {
        Self(vec!["registry:catalog:*".to_owned()])
    }

    /// Add the challenge's scope when it names something not yet covered.
    pub(crate) fn with_challenge(mut self, scope: Option<&str>) -> Self {
        if let Some(sc) = scope {
            for part in sc.split(' ').filter(|p| !p.is_empty()) {
                if !self.0.iter().any(|s| s == part) {
                    self.0.push(part.to_owned());
                }
            }
        }
        self
    }

    pub(crate) fn key(&self) -> String {
        self.0.join(" ")
    }
}

/// What kiti knows about a registry's authentication.
#[derive(Clone, Debug)]
pub(crate) enum Scheme {
    Basic,
    Bearer {
        realm: String,
        service: Option<String>,
    },
}

#[derive(Clone)]
pub(crate) struct Token {
    pub(crate) value: SecretString,
    expires: Instant,
}

/// Tokens are fetched again after this long, whatever lifetime the server
/// states.
const MAX_LIFETIME: Duration = Duration::from_hours(24);

impl Token {
    pub(crate) fn new(value: SecretString, lifetime: Duration) -> Self {
        let lifetime = lifetime.min(MAX_LIFETIME);
        // Refresh a little early; tokens with tiny lifetimes are still used once.
        let margin = Duration::from_secs(10).min(lifetime / 2);
        Self {
            value,
            expires: (Instant::now() + lifetime).checked_sub(margin).unwrap(),
        }
    }
}

/// Per-client authentication state; never logged.
#[derive(Default)]
pub(crate) struct AuthState {
    schemes: Mutex<HashMap<String, Scheme>>,
    tokens: Mutex<HashMap<(String, String), Token>>,
}

impl fmt::Debug for AuthState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthState").finish_non_exhaustive()
    }
}

impl AuthState {
    pub(crate) fn scheme(&self, registry: &str) -> Option<Scheme> {
        lock(&self.schemes).get(registry).cloned()
    }

    pub(crate) fn set_scheme(&self, registry: &str, scheme: Scheme) {
        lock(&self.schemes).insert(registry.to_owned(), scheme);
    }

    pub(crate) fn token(&self, registry: &str, scope: &Scope) -> Option<Token> {
        let key = (registry.to_owned(), scope.key());
        let mut map = lock(&self.tokens);
        match map.get(&key) {
            Some(t) if t.expires > Instant::now() => Some(t.clone()),
            Some(_) => {
                map.remove(&key);
                None
            }
            None => None,
        }
    }

    pub(crate) fn store_token(&self, registry: &str, scope: &Scope, token: Token) {
        lock(&self.tokens).insert((registry.to_owned(), scope.key()), token);
    }

    pub(crate) fn forget_token(&self, registry: &str, scope: &Scope) {
        lock(&self.tokens).remove(&(registry.to_owned(), scope.key()));
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Token endpoint response.
#[derive(serde::Deserialize)]
pub(crate) struct TokenResponse {
    #[serde(default)]
    pub(crate) token: Option<String>,
    #[serde(default)]
    pub(crate) access_token: Option<String>,
    #[serde(default)]
    pub(crate) expires_in: serde_json::Value,
}

impl TokenResponse {
    /// How long the token is valid: a minute unless the server states a
    /// whole number of seconds, a second when that says it already expired.
    pub(crate) fn lifetime(&self) -> Duration {
        let stated = &self.expires_in;
        let secs = stated
            .as_u64()
            .or_else(|| stated.is_i64().then_some(0))
            .unwrap_or(60);
        Duration::from_secs(secs.max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_table() {
        let bearer = |realm: &str, service: Option<&str>, scope: Option<&str>| Challenge::Bearer {
            realm: realm.into(),
            service: service.map(Into::into),
            scope: scope.map(Into::into),
        };
        let cases = [
            (
                r#"Bearer realm="https://auth.docker.io/token",service="registry.docker.io",scope="repository:library/busybox:pull""#,
                Some(bearer(
                    "https://auth.docker.io/token",
                    Some("registry.docker.io"),
                    Some("repository:library/busybox:pull"),
                )),
            ),
            (
                r#"bearer realm="https://ghcr.io/token", service="ghcr.io", scope="repository:a/b:pull,push""#,
                Some(bearer(
                    "https://ghcr.io/token",
                    Some("ghcr.io"),
                    Some("repository:a/b:pull,push"),
                )),
            ),
            (
                r"Bearer realm=https://h/token,service=h",
                Some(bearer("https://h/token", Some("h"), None)),
            ),
            (r#"Basic realm="zot""#, Some(Challenge::Basic)),
            (
                r#"Basic realm="Registry Realm", Bearer realm="https://h/t""#,
                Some(bearer("https://h/t", None, None)),
            ),
            (r#"Bearer realm="a\"b""#, Some(bearer("a\"b", None, None))),
            (r#"Bearer service="x""#, None),
            ("Negotiate", None),
            ("", None),
        ];
        for (input, want) in cases {
            assert_eq!(Challenge::parse(input), want, "{input}");
        }
    }

    #[test]
    fn scope_merges_challenge() {
        let s = Scope::mount("a/b", "c/d").with_challenge(Some("repository:a/b:pull,push x:y:z"));
        assert_eq!(
            s.key(),
            "repository:a/b:pull,push repository:c/d:pull x:y:z"
        );
    }

    #[test]
    fn credentials_debug_redacts() {
        let c = Credentials::new("u", SecretString::from("hunter2".to_owned()));
        assert!(!format!("{c:?}").contains("hunter2"));
    }

    #[test]
    fn token_cache_expires() {
        let st = AuthState::default();
        let sc = Scope::pull("x");
        st.store_token(
            "r",
            &sc,
            Token::new(SecretString::from("t".to_owned()), Duration::ZERO),
        );
        assert!(st.token("r", &sc).is_none());
        st.store_token(
            "r",
            &sc,
            Token::new(SecretString::from("t".to_owned()), Duration::from_mins(5)),
        );
        assert!(st.token("r", &sc).is_some());
        assert!(st.token("r", &Scope::push("x")).is_none());
        st.forget_token("r", &sc);
        assert!(st.token("r", &sc).is_none());
        // Any lifetime a server may send.
        st.store_token(
            "r",
            &sc,
            Token::new(SecretString::from("t".to_owned()), Duration::MAX),
        );
        assert!(st.token("r", &sc).is_some());
    }

    #[test]
    fn token_lifetimes() {
        let parse = |s: &str| serde_json::from_str::<TokenResponse>(s).map(|t| t.lifetime());
        for (body, secs) in [
            (r#"{"token":"t"}"#, 60),
            (r#"{"token":"t","expires_in":null}"#, 60),
            (r#"{"token":"t","expires_in":0}"#, 1),
            (r#"{"token":"t","expires_in":-5}"#, 1),
            (r#"{"token":"t","expires_in":300}"#, 300),
            (
                r#"{"token":"t","expires_in":18446744073709551615}"#,
                u64::MAX,
            ),
        ] {
            assert_eq!(parse(body).unwrap(), Duration::from_secs(secs), "{body}");
        }
        for unusable in [
            "\"soon\"",
            "\"300\"",
            "300.5",
            "1e30",
            "99999999999999999999",
            "[]",
        ] {
            let body = format!(r#"{{"token":"t","expires_in":{unusable}}}"#);
            assert_eq!(parse(&body).unwrap(), Duration::from_mins(1), "{body}");
        }
    }
}

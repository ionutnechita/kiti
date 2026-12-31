// SPDX-License-Identifier: Apache-2.0
//! The registry client: connections, retries, authentication and the
//! distribution API operations.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use base64::Engine as _;
use bytes::{Bytes, BytesMut};
use futures::stream::BoxStream;
use futures::{Stream, StreamExt};
use kiti_artifact::{Digest, Hasher, ProxyConfig, redact_url};
use reqwest::header::{self, HeaderMap, HeaderName, HeaderValue};
use reqwest::redirect::Policy;
use reqwest::{Method, StatusCode};
use secrecy::{ExposeSecret, SecretString};
use tokio::io::AsyncWriteExt;
use url::Url;

use crate::auth::{AuthState, Challenge, Scheme, Scope, Token, TokenResponse};
use crate::manifest::{MANIFEST_MEDIA_TYPES, Manifest};
use crate::{Credentials, OciError, Reference};

const DOCKER_CONTENT_DIGEST: &str = "docker-content-digest";
/// Error bodies are read up to this size for their messages.
const MAX_ERROR_BODY: u64 = 16 * 1024;
const MAX_TOKEN_BODY: u64 = 64 * 1024;
const MAX_LIST_BODY: u64 = 8 * 1024 * 1024;
const PAGE_SIZE: u32 = 1000;
/// Once it has all bytes of a blob, a registry gets
/// [`ClientOptions::read_timeout`] plus the time storing and hashing them
/// takes at this rate (per second).
const MIN_STORE_RATE: u64 = 10 * 1024 * 1024;
/// Blobs in memory are sent in pieces of this size, to see their progress.
const PIECE: usize = 64 * 1024;
/// How long to wait for the text of an error response.
const ERROR_BODY_TIMEOUT: Duration = Duration::from_secs(10);

/// How blobs are uploaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadMode {
    /// `POST` to open a session, one `PUT` with the whole blob.
    Monolithic,
    /// `POST`, one `PATCH` per chunk of `chunk_size` bytes, a closing `PUT`.
    Chunked { chunk_size: usize },
}

/// Configuration of a [`Client`].
#[derive(Clone)]
pub struct ClientOptions {
    /// Timeout for establishing a TCP/TLS connection.
    pub connect_timeout: Duration,
    /// Maximum time without receiving data on an established request; for
    /// an upload, without the registry taking any. Storing a blob it has
    /// received may take longer, by the blob's size.
    pub read_timeout: Duration,
    /// Total attempts per request for transport errors, 408, 429 and 5xx
    /// (1 = no retries).
    pub max_attempts: u32,
    /// Backoff before the second attempt; doubles for each further one.
    pub initial_backoff: Duration,
    /// Cap for the backoff and for honoured `Retry-After` values.
    pub max_backoff: Duration,
    /// Extra PEM CA certificates trusted in addition to the system roots
    /// (e.g. the kiti CA of the local registry).
    pub extra_ca_pem: Option<Vec<u8>>,
    pub proxy: ProxyConfig,
    /// Registries (`host[:port]`) always reached without proxy, typically
    /// the local registry.
    pub no_proxy: Vec<String>,
    /// Registries spoken to over plain HTTP (tests, never production).
    pub plain_http: Vec<String>,
    /// Credentials by registry name as written in references (`docker.io`,
    /// `registry.local:9000`). Registries without an entry are accessed
    /// anonymously.
    pub credentials: HashMap<String, Credentials>,
    /// Manifests larger than this are refused.
    pub max_manifest_size: u64,
    /// Blobs larger than this are refused (in addition to the descriptor
    /// size, which is always enforced).
    pub max_blob_size: Option<u64>,
    pub upload: UploadMode,
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(15),
            read_timeout: Duration::from_mins(1),
            max_attempts: 4,
            initial_backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(30),
            extra_ca_pem: None,
            proxy: ProxyConfig::Env,
            no_proxy: Vec::new(),
            plain_http: Vec::new(),
            credentials: HashMap::new(),
            max_manifest_size: 4 * 1024 * 1024,
            max_blob_size: None,
            upload: UploadMode::Monolithic,
        }
    }
}

impl fmt::Debug for ClientOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut registries: Vec<&String> = self.credentials.keys().collect();
        registries.sort();
        f.debug_struct("ClientOptions")
            .field("connect_timeout", &self.connect_timeout)
            .field("read_timeout", &self.read_timeout)
            .field("max_attempts", &self.max_attempts)
            .field("initial_backoff", &self.initial_backoff)
            .field("max_backoff", &self.max_backoff)
            .field("extra_ca_pem", &self.extra_ca_pem.as_ref().map(Vec::len))
            .field("proxy", &self.proxy)
            .field("no_proxy", &self.no_proxy)
            .field("plain_http", &self.plain_http)
            .field("credentials_for", &registries)
            .field("max_manifest_size", &self.max_manifest_size)
            .field("max_blob_size", &self.max_blob_size)
            .field("upload", &self.upload)
            .finish()
    }
}

/// What a manifest `HEAD` reported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestHead {
    pub media_type: Option<String>,
    /// From `Docker-Content-Digest`, or the requested digest.
    pub digest: Option<Digest>,
    pub size: Option<u64>,
}

/// Result of a blob push.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushOutcome {
    /// The blob was uploaded (`bytes` sent).
    Uploaded { bytes: u64 },
    /// The blob was mounted from another repository of the same registry.
    Mounted,
    /// The repository already had the blob.
    Skipped,
}

/// OCI distribution client.
///
/// Cheap to clone; clones share the connection pool and the token cache.
#[derive(Clone, Debug)]
pub struct Client {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    http: reqwest::Client,
    /// For requests that change the registry: like `http`, but a redirect
    /// from HTTPS to plain HTTP is not followed, and each request has its
    /// own time limit (the client's would count the time spent sending).
    uploads: reqwest::Client,
    opts: ClientOptions,
    auth: AuthState,
    /// Registries that did not answer (see [`crate::copy`]).
    unreachable: Mutex<HashSet<String>>,
}

/// Body of a request: replayable, or a stream that can be sent once.
enum ReqBody {
    Empty,
    Bytes(Bytes),
    Once(Option<BoxStream<'static, Result<Bytes, OciError>>>),
}

impl ReqBody {
    /// The body to send next; sending a blob is recorded in `progress`.
    fn next(&mut self, progress: &Arc<Progress>) -> Option<reqwest::Body> {
        match self {
            Self::Empty => Some(reqwest::Body::from(Bytes::new())),
            Self::Bytes(b) if progress.left() == 0 => Some(reqwest::Body::from(b.clone())),
            Self::Bytes(b) => {
                let mut b = b.clone();
                let pieces = std::iter::from_fn(move || {
                    (!b.is_empty()).then(|| Ok(b.split_to(b.len().min(PIECE))))
                });
                Some(progress.track(futures::stream::iter(pieces).boxed()))
            }
            Self::Once(b) => b.take().map(|s| progress.track(s)),
        }
    }

    fn replayable(&self) -> bool {
        !matches!(self, Self::Once(_))
    }
}

/// How far sending a blob got.
struct Progress(Mutex<Sending>);

struct Sending {
    /// Bytes not yet handed to the connection.
    left: u64,
    /// When the connection last took some; `None` while it waits for more
    /// from where the blob comes from.
    last: Option<Instant>,
}

impl Progress {
    fn new(left: u64) -> Arc<Self> {
        Arc::new(Self(Mutex::new(Sending {
            left,
            last: Some(Instant::now()),
        })))
    }

    fn state(&self) -> MutexGuard<'_, Sending> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn left(&self) -> u64 {
        self.state().left
    }

    fn track(
        self: &Arc<Self>,
        mut stream: BoxStream<'static, Result<Bytes, OciError>>,
    ) -> reqwest::Body {
        let progress = Arc::clone(self);
        reqwest::Body::wrap_stream(futures::stream::poll_fn(move |cx| {
            let next = stream.poll_next_unpin(cx);
            let mut s = progress.state();
            s.last = next.is_ready().then(Instant::now);
            if let Poll::Ready(Some(Ok(b))) = &next {
                s.left = s.left.saturating_sub(b.len() as u64);
            }
            next
        }))
    }

    /// Returns once nothing moved for `idle`, or for `idle + store` when
    /// everything is sent.
    async fn stalled(&self, idle: Duration, store: Duration) {
        loop {
            let due = {
                let s = self.state();
                let limit = if s.left == 0 { idle + store } else { idle };
                s.last.unwrap_or_else(Instant::now) + limit
            };
            if due <= Instant::now() {
                return;
            }
            tokio::time::sleep_until(due.into()).await;
        }
    }
}

struct Req {
    method: Method,
    url: Url,
    registry: String,
    scope: Scope,
    headers: Vec<(HeaderName, HeaderValue)>,
    body: ReqBody,
    /// Bytes of a blob this request sends, or has the registry store.
    transfer: u64,
}

impl Req {
    fn new(method: Method, url: Url, registry: &str, scope: Scope) -> Self {
        Self {
            method,
            url,
            registry: registry.to_owned(),
            scope,
            headers: Vec::new(),
            body: ReqBody::Empty,
            transfer: 0,
        }
    }

    fn header(mut self, name: HeaderName, value: &str) -> Self {
        if let Ok(v) = HeaderValue::from_str(value) {
            self.headers.push((name, v));
        }
        self
    }

    fn body(mut self, body: ReqBody) -> Self {
        self.body = body;
        self
    }

    fn transfer(mut self, bytes: u64) -> Self {
        self.transfer = bytes;
        self
    }
}

impl Client {
    pub fn new(opts: ClientOptions) -> Result<Self, OciError> {
        kiti_core::tls::ensure_crypto_provider();
        let http = Self::http_client(&opts, Policy::default(), Some(opts.read_timeout))?;
        let uploads = Self::http_client(
            &opts,
            Policy::custom(|attempt| {
                let https = attempt.previous().last().map(Url::scheme) == Some("https");
                if https && attempt.url().scheme() != "https" {
                    attempt.stop()
                } else {
                    Policy::default().redirect(attempt)
                }
            }),
            None,
        )?;
        Ok(Self {
            inner: Arc::new(Inner {
                http,
                uploads,
                opts,
                auth: AuthState::default(),
                unreachable: Mutex::default(),
            }),
        })
    }

    fn http_client(
        opts: &ClientOptions,
        redirects: Policy,
        read_timeout: Option<Duration>,
    ) -> Result<reqwest::Client, OciError> {
        let mut builder = reqwest::Client::builder()
            .redirect(redirects)
            .user_agent(format!("kiti/{}", kiti_core::VERSION))
            .connect_timeout(opts.connect_timeout);
        if let Some(t) = read_timeout {
            builder = builder.read_timeout(t);
        }
        if let Some(pem) = &opts.extra_ca_pem {
            let certs = reqwest::Certificate::from_pem_bundle(pem).map_err(|e| {
                OciError::InvalidCaBundle {
                    reason: e.to_string(),
                }
            })?;
            if certs.is_empty() {
                return Err(OciError::InvalidCaBundle {
                    reason: "no certificates found".into(),
                });
            }
            builder = builder.tls_certs_merge(certs);
        }
        builder = kiti_artifact::configure_proxy(builder, &opts.proxy, &opts.no_proxy, |k| {
            std::env::var(k).ok()
        })
        .map_err(|reason| OciError::Proxy { reason })?;
        builder
            .build()
            .map_err(|e| OciError::Client(e.without_url()))
    }

    pub(crate) fn unreachable(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.inner
            .unreachable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn options(&self) -> &ClientOptions {
        &self.inner.opts
    }

    // ---- URLs -----------------------------------------------------------

    pub(crate) fn base(&self, registry: &str, api_host: &str) -> Url {
        let o = &self.inner.opts;
        let scheme = if o.plain_http.iter().any(|h| h == registry || h == api_host) {
            "http"
        } else {
            "https"
        };
        Url::parse(&format!("{scheme}://{api_host}/v2/")).expect("validated registry host")
    }

    /// The API base of `registry`, as named in references. Its login is only
    /// ever sent to this origin (scheme, host and port).
    fn registry_base(&self, registry: &str) -> Result<Url, OciError> {
        let probe = Reference::new(registry, "x")?;
        Ok(self.base(probe.registry(), probe.api_host()))
    }

    fn repo_url(&self, r: &Reference, tail: &str) -> Url {
        let base = self.base(r.registry(), r.api_host());
        base.join(&format!("{}/{tail}", r.repository()))
            .expect("validated repository")
    }

    // ---- core request loop ---------------------------------------------

    async fn send(&self, mut req: Req) -> Result<reqwest::Response, OciError> {
        let shown = redact_url(&req.url);
        // An upload `Location` may lead to another origin: it gets the
        // request, not the registry's login. Redirects that reqwest follows
        // drop the header by the same rule.
        let home = self.registry_base(&req.registry)?.origin();
        let at_home = req.url.origin() == home;
        let read_only = matches!(req.method, Method::GET | Method::HEAD);
        let http = if read_only {
            &self.inner.http
        } else {
            &self.inner.uploads
        };
        let max = self.inner.opts.max_attempts.max(1);
        let mut attempt: u32 = 1;
        let mut reauthed = false;
        loop {
            let auth = if at_home {
                self.authorization(&req.registry, &req.scope).await?
            } else {
                None
            };
            // Bytes of a blob in this request's own body.
            let sending = match &req.body {
                ReqBody::Bytes(b) if req.transfer > 0 => b.len() as u64,
                ReqBody::Once(_) => req.transfer,
                _ => 0,
            };
            let progress = Progress::new(sending);
            let Some(body) = req.body.next(&progress) else {
                return Err(OciError::Protocol {
                    url: shown,
                    reason: "a streamed request body cannot be replayed".into(),
                });
            };
            let mut rb = http.request(req.method.clone(), req.url.clone()).body(body);
            let idle = self.inner.opts.read_timeout;
            if matches!(req.body, ReqBody::Once(_)) || sending > 0 {
                rb = rb.header(header::CONTENT_LENGTH, sending);
            }
            if !read_only && req.transfer == 0 {
                rb = rb.timeout(idle);
            }
            for (k, v) in &req.headers {
                rb = rb.header(k, v);
            }
            if let Some(mut v) = auth {
                v.set_sensitive(true);
                rb = rb.header(header::AUTHORIZATION, v);
            }
            let retry_ok = attempt < max && req.body.replayable();
            let store = Duration::from_millis(req.transfer.saturating_mul(1000) / MIN_STORE_RATE);
            let sent = tokio::select! {
                sent = rb.send() => sent.map_err(|e| {
                    let transient =
                        e.is_connect() || e.is_timeout() || e.is_request() || e.is_body();
                    let error = OciError::Transport {
                        url: shown.clone(),
                        source: e.without_url(),
                    };
                    (transient, error)
                }),
                () = progress.stalled(idle, store), if req.transfer > 0 => {
                    let url = shown.clone();
                    Err((true, OciError::UploadStalled { url, after: idle }))
                }
            };
            let resp = match sent {
                Ok(r) => r,
                Err((transient, error)) => {
                    if transient && retry_ok {
                        let delay = self.backoff(attempt);
                        tracing::warn!(url = %shown, attempt, delay_ms = delay.as_millis(), error = %error, "registry request failed; retrying");
                        tokio::time::sleep(delay).await;
                        attempt += 1;
                        continue;
                    }
                    return Err(error);
                }
            };
            let status = resp.status();
            tracing::debug!(method = %req.method, url = %shown, status = status.as_u16(), "registry request");
            if !read_only
                && status.is_redirection()
                && resp.url().scheme() == "https"
                && let Some(next) = header_str(resp.headers(), header::LOCATION.as_str())
                    .and_then(|l| resp.url().join(l).ok())
                    .filter(|n| n.scheme() != "https")
            {
                return Err(OciError::InsecureUpload {
                    registry: req.registry,
                    url: redact_url(&next),
                });
            }
            if status == StatusCode::UNAUTHORIZED {
                // Another origin (an upload location, a redirect target) may
                // not say where the registry's login goes.
                if resp.url().origin() != home {
                    return Err(OciError::OtherOrigin {
                        registry: req.registry,
                        url: redact_url(resp.url()),
                    });
                }
                let challenge = resp
                    .headers()
                    .get_all(header::WWW_AUTHENTICATE)
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .filter_map(Challenge::parse)
                    .max_by_key(|c| matches!(c, Challenge::Bearer { .. }));
                if reauthed || !req.body.replayable() || challenge.is_none() {
                    self.inner.auth.forget_token(&req.registry, &req.scope);
                    return Err(OciError::Unauthorized {
                        url: shown,
                        status: 401,
                    });
                }
                reauthed = true;
                self.inner.auth.forget_token(&req.registry, &req.scope);
                match challenge {
                    Some(Challenge::Basic) => {
                        self.inner.auth.set_scheme(&req.registry, Scheme::Basic);
                    }
                    Some(Challenge::Bearer {
                        realm,
                        service,
                        scope,
                    }) => {
                        self.inner
                            .auth
                            .set_scheme(&req.registry, Scheme::Bearer { realm, service });
                        req.scope = req.scope.clone().with_challenge(scope.as_deref());
                    }
                    None => {}
                }
                continue;
            }
            let transient = matches!(status.as_u16(), 408 | 429 | 500..=599);
            if transient && retry_ok {
                let delay = retry_after(&resp).map_or_else(
                    || self.backoff(attempt),
                    |d| d.min(self.inner.opts.max_backoff),
                );
                tracing::warn!(url = %shown, attempt, status = status.as_u16(), delay_ms = delay.as_millis(), "registry request failed; retrying");
                tokio::time::sleep(delay).await;
                attempt += 1;
                continue;
            }
            return Ok(resp);
        }
    }

    /// The `Authorization` value for a request, if the registry is known
    /// to want one.
    async fn authorization(
        &self,
        registry: &str,
        scope: &Scope,
    ) -> Result<Option<HeaderValue>, OciError> {
        let creds = self.inner.opts.credentials.get(registry);
        let value = match self.inner.auth.scheme(registry) {
            None => None,
            Some(Scheme::Basic) => creds.map(basic),
            Some(Scheme::Bearer { realm, service }) => {
                let token = if let Some(t) = self.inner.auth.token(registry, scope) {
                    t
                } else {
                    let t = self
                        .fetch_token(registry, &realm, service.as_deref(), scope, creds)
                        .await?;
                    self.inner.auth.store_token(registry, scope, t.clone());
                    t
                };
                Some(format!("Bearer {}", token.value.expose_secret()))
            }
        };
        Ok(value.and_then(|v| HeaderValue::from_str(&v).ok()))
    }

    async fn fetch_token(
        &self,
        registry: &str,
        realm: &str,
        service: Option<&str>,
        scope: &Scope,
        creds: Option<&Credentials>,
    ) -> Result<Token, OciError> {
        let token_err = |reason: String| OciError::Token {
            realm: realm.chars().take(200).collect(),
            reason,
        };
        let mut url = Url::parse(realm).map_err(|e| token_err(format!("bad realm URL: {e}")))?;
        let plain_ok = self.inner.opts.plain_http.iter().any(|h| h == registry);
        if url.scheme() != "https" && !(plain_ok && url.scheme() == "http") {
            return Err(token_err("the realm must be an https:// URL".into()));
        }
        {
            let mut q = url.query_pairs_mut();
            if let Some(s) = service {
                q.append_pair("service", s);
            }
            for s in &scope.0 {
                q.append_pair("scope", s);
            }
        }
        let shown = redact_url(&url);
        let max = self.inner.opts.max_attempts.max(1);
        let mut attempt = 1;
        loop {
            let mut rb = self.inner.http.get(url.clone());
            if let Some(c) = creds
                && let Ok(mut v) = HeaderValue::from_str(&basic(c))
            {
                v.set_sensitive(true);
                rb = rb.header(header::AUTHORIZATION, v);
            }
            let result = rb.send().await;
            let transient = match &result {
                Ok(r) => matches!(r.status().as_u16(), 408 | 429 | 500..=599),
                Err(e) => e.is_connect() || e.is_timeout() || e.is_request(),
            };
            if transient && attempt < max {
                tokio::time::sleep(self.backoff(attempt)).await;
                attempt += 1;
                continue;
            }
            let resp = result.map_err(|e| OciError::Transport {
                url: shown.clone(),
                source: e.without_url(),
            })?;
            let status = resp.status();
            if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
                return Err(OciError::Unauthorized {
                    url: shown,
                    status: status.as_u16(),
                });
            }
            if !status.is_success() {
                return Err(token_err(format!("HTTP {}", status.as_u16())));
            }
            let body = read_limited(resp, MAX_TOKEN_BODY, &shown).await?;
            let parsed: TokenResponse = serde_json::from_slice(&body)
                .map_err(|e| token_err(format!("bad token response: {e}")))?;
            let lifetime = parsed.lifetime();
            let value = parsed
                .token
                .filter(|t| !t.is_empty())
                .or(parsed.access_token)
                .ok_or_else(|| token_err("no token in response".into()))?;
            tracing::debug!(realm = %shown, scope = %scope.key(), "obtained registry token");
            let value = SecretString::from(value);
            kiti_core::redact::register(&value);
            return Ok(Token::new(value, lifetime));
        }
    }

    /// Exponential backoff with jitter in `[d/2, d]`, capped at `max_backoff`.
    fn backoff(&self, attempt: u32) -> Duration {
        let o = &self.inner.opts;
        let exp = attempt.saturating_sub(1).min(20);
        let full = o
            .initial_backoff
            .saturating_mul(1 << exp)
            .min(o.max_backoff);
        let ms = u64::try_from(full.as_millis()).unwrap_or(u64::MAX);
        let half = ms / 2;
        Duration::from_millis(half + random_u64() % (half + 1))
    }

    // ---- manifests ------------------------------------------------------

    /// `HEAD` a manifest; `None` when it does not exist.
    pub async fn head_manifest(&self, r: &Reference) -> Result<Option<ManifestHead>, OciError> {
        let url = self.repo_url(r, &format!("manifests/{}", r.manifest_selector()));
        let resp = self
            .send(
                Req::new(Method::HEAD, url, r.registry(), Scope::pull(r.repository()))
                    .header(header::ACCEPT, &MANIFEST_MEDIA_TYPES.join(", ")),
            )
            .await?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let resp = check(resp).await?;
        let h = resp.headers();
        Ok(Some(ManifestHead {
            media_type: header_str(h, header::CONTENT_TYPE.as_str())
                .map(|c| c.split(';').next().unwrap_or("").trim().to_owned()),
            digest: header_str(h, DOCKER_CONTENT_DIGEST)
                .and_then(|d| d.parse().ok())
                .or_else(|| r.digest().cloned()),
            size: resp.content_length().filter(|n| *n > 0).or_else(|| {
                header_str(h, header::CONTENT_LENGTH.as_str()).and_then(|v| v.parse().ok())
            }),
        }))
    }

    /// Fetch a manifest, keeping its raw bytes.
    ///
    /// When `r` is pinned by digest the content must match it; otherwise a
    /// `Docker-Content-Digest` header, if sent, must match the content.
    pub async fn get_manifest(&self, r: &Reference) -> Result<Manifest, OciError> {
        let url = self.repo_url(r, &format!("manifests/{}", r.manifest_selector()));
        let shown = redact_url(&url);
        let resp = self
            .send(
                Req::new(Method::GET, url, r.registry(), Scope::pull(r.repository()))
                    .header(header::ACCEPT, &MANIFEST_MEDIA_TYPES.join(", ")),
            )
            .await?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Err(OciError::NotFound {
                what: format!("manifest {r}"),
            });
        }
        let resp = check(resp).await?;
        let content_type =
            header_str(resp.headers(), header::CONTENT_TYPE.as_str()).map(str::to_owned);
        let header_digest = header_str(resp.headers(), DOCKER_CONTENT_DIGEST)
            .and_then(|d| d.parse::<Digest>().ok());
        let bytes = read_limited_as(resp, self.inner.opts.max_manifest_size, &shown, || {
            format!("manifest {r}")
        })
        .await?;
        let mut m = Manifest::from_bytes(bytes, content_type.as_deref())?;
        let expected = r.digest().cloned().or(header_digest);
        if let Some(want) = expected {
            let actual = Digest::compute(want.algorithm(), &m.bytes);
            if actual != want {
                return Err(OciError::DigestMismatch {
                    what: format!("manifest {r}"),
                    expected: want.to_string(),
                    actual: actual.to_string(),
                });
            }
            m.digest = want;
        }
        Ok(m)
    }

    /// Push `manifest` to `r`'s tag, or to its digest when it has no tag.
    /// Returns the manifest digest.
    pub async fn push_manifest(
        &self,
        r: &Reference,
        manifest: &Manifest,
    ) -> Result<Digest, OciError> {
        let selector = match (r.tag(), r.digest()) {
            (Some(t), _) => t.to_owned(),
            (None, Some(d)) if *d == manifest.digest => d.to_string(),
            (None, Some(_)) => {
                return Err(OciError::InvalidTarget {
                    target: r.to_string(),
                    reason: "the reference digest differs from the manifest digest",
                });
            }
            (None, None) => manifest.digest.to_string(),
        };
        let url = self.repo_url(r, &format!("manifests/{selector}"));
        let resp = self
            .send(
                Req::new(Method::PUT, url, r.registry(), Scope::push(r.repository()))
                    .header(header::CONTENT_TYPE, &manifest.media_type)
                    .body(ReqBody::Bytes(manifest.bytes.clone())),
            )
            .await?;
        let resp = check(resp).await?;
        if let Some(d) =
            header_str(resp.headers(), DOCKER_CONTENT_DIGEST).and_then(|d| d.parse::<Digest>().ok())
            && d.algorithm() == manifest.digest.algorithm()
            && d != manifest.digest
        {
            return Err(OciError::DigestMismatch {
                what: format!("pushed manifest {r}"),
                expected: manifest.digest.to_string(),
                actual: d.to_string(),
            });
        }
        tracing::debug!(target = %r, digest = %manifest.digest, "manifest pushed");
        Ok(manifest.digest.clone())
    }

    // ---- blobs ----------------------------------------------------------

    /// `HEAD` a blob; its size, or `None` when it does not exist.
    pub async fn head_blob(&self, r: &Reference, digest: &Digest) -> Result<Option<u64>, OciError> {
        let url = self.repo_url(r, &format!("blobs/{digest}"));
        let resp = self
            .send(Req::new(
                Method::HEAD,
                url,
                r.registry(),
                Scope::pull(r.repository()),
            ))
            .await?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let resp = check(resp).await?;
        Ok(Some(
            header_str(resp.headers(), header::CONTENT_LENGTH.as_str())
                .and_then(|v| v.parse().ok())
                .or(resp.content_length())
                .unwrap_or(0),
        ))
    }

    /// Stream a blob, verified against `digest` (and `size` when known).
    ///
    /// The stream yields an error instead of ending when the content does
    /// not match; only a stream that ended cleanly was verified.
    pub async fn get_blob(
        &self,
        r: &Reference,
        digest: &Digest,
        size: Option<u64>,
    ) -> Result<BlobStream, OciError> {
        let what = format!("blob {digest} of {}", r.name());
        if let (Some(s), Some(limit)) = (size, self.inner.opts.max_blob_size)
            && s > limit
        {
            return Err(OciError::TooLarge { what, limit });
        }
        let url = self.repo_url(r, &format!("blobs/{digest}"));
        let shown = redact_url(&url);
        let resp = self
            .send(Req::new(
                Method::GET,
                url,
                r.registry(),
                Scope::pull(r.repository()),
            ))
            .await?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Err(OciError::NotFound { what });
        }
        let resp = check(resp).await?;
        let limit = match (size, self.inner.opts.max_blob_size) {
            (Some(s), _) => Some(s),
            (None, l) => l,
        };
        match (resp.content_length(), size, limit) {
            (Some(len), Some(expected), _) if len != expected => {
                return Err(OciError::SizeMismatch {
                    what,
                    expected,
                    actual: len,
                });
            }
            (Some(len), None, Some(limit)) if len > limit => {
                return Err(OciError::TooLarge { what, limit });
            }
            _ => {}
        }
        Ok(BlobStream {
            inner: resp.bytes_stream().boxed(),
            hasher: Some(Hasher::new(digest.algorithm())),
            expected: digest.clone(),
            size,
            limit,
            read: 0,
            url: shown,
            what,
            done: false,
        })
    }

    /// A whole blob in memory, verified; for configs and other small blobs.
    pub async fn get_blob_bytes(
        &self,
        r: &Reference,
        digest: &Digest,
        size: Option<u64>,
    ) -> Result<Bytes, OciError> {
        let mut s = self.get_blob(r, digest, size).await?;
        let mut buf = BytesMut::new();
        while let Some(chunk) = s.next().await {
            buf.extend_from_slice(&chunk?);
        }
        Ok(buf.freeze())
    }

    /// Download a blob into `dest` (atomically, mode 0644, after
    /// verification). Returns the number of bytes written.
    pub async fn pull_blob_to_file(
        &self,
        r: &Reference,
        digest: &Digest,
        size: Option<u64>,
        dest: &Path,
    ) -> Result<u64, OciError> {
        let dir = dest
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let (tmp, written) = self.download_blob(r, digest, size, dir).await?;
        set_public_mode(tmp.as_file()).map_err(|e| OciError::io(tmp.path(), e))?;
        tmp.persist(dest).map_err(|e| OciError::io(dest, e.error))?;
        Ok(written)
    }

    /// Download a blob into a temporary file (mode 0600) in `dir`, created
    /// if missing; verified and synced. Returns it and the bytes written.
    pub(crate) async fn download_blob(
        &self,
        r: &Reference,
        digest: &Digest,
        size: Option<u64>,
        dir: &Path,
    ) -> Result<(tempfile::NamedTempFile, u64), OciError> {
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|e| OciError::io(dir, e))?;
        let tmp = tempfile::Builder::new()
            .prefix(".kiti-oci-")
            .tempfile_in(dir)
            .map_err(|e| OciError::io(dir, e))?;
        let std_file = tmp
            .as_file()
            .try_clone()
            .map_err(|e| OciError::io(tmp.path(), e))?;
        let mut w =
            tokio::io::BufWriter::with_capacity(64 * 1024, tokio::fs::File::from_std(std_file));
        let mut s = self.get_blob(r, digest, size).await?;
        let mut written = 0u64;
        while let Some(chunk) = s.next().await {
            let chunk = chunk?;
            w.write_all(&chunk)
                .await
                .map_err(|e| OciError::io(tmp.path(), e))?;
            written += chunk.len() as u64;
        }
        w.flush().await.map_err(|e| OciError::io(tmp.path(), e))?;
        w.get_mut()
            .sync_all()
            .await
            .map_err(|e| OciError::io(tmp.path(), e))?;
        drop(w);
        Ok((tmp, written))
    }

    /// Try a cross-repository mount of `digest` from `from` (same registry)
    /// into `r`. `true` when the registry mounted it.
    pub async fn mount_blob(
        &self,
        r: &Reference,
        digest: &Digest,
        from: &Reference,
    ) -> Result<bool, OciError> {
        if from.registry() != r.registry() {
            return Ok(false);
        }
        let mut url = self.repo_url(r, "blobs/uploads/");
        url.query_pairs_mut()
            .append_pair("mount", &digest.to_string())
            .append_pair("from", from.repository());
        let resp = self
            .send(Req::new(
                Method::POST,
                url,
                r.registry(),
                Scope::mount(r.repository(), from.repository()),
            ))
            .await?;
        // 202 means the registry opened an upload session instead; it
        // expires on its own.
        Ok(check(resp).await?.status() == StatusCode::CREATED)
    }

    /// Upload `data` as blob `digest` to `r`, unless it already exists.
    pub async fn push_blob(
        &self,
        r: &Reference,
        digest: &Digest,
        data: Bytes,
    ) -> Result<PushOutcome, OciError> {
        if self.head_blob(r, digest).await?.is_some() {
            return Ok(PushOutcome::Skipped);
        }
        let actual = Digest::compute(digest.algorithm(), &data);
        if actual != *digest {
            return Err(OciError::DigestMismatch {
                what: "blob to push".into(),
                expected: digest.to_string(),
                actual: actual.to_string(),
            });
        }
        let len = data.len() as u64;
        self.upload(r, digest, len, BlobBody::Bytes(data)).await?;
        Ok(PushOutcome::Uploaded { bytes: len })
    }

    /// Upload a blob whose content arrives as a stream (no existence check).
    pub(crate) async fn upload(
        &self,
        r: &Reference,
        digest: &Digest,
        size: u64,
        body: BlobBody,
    ) -> Result<(), OciError> {
        let location = self.start_upload(r).await?;
        let (mut url, put_body) = match self.inner.opts.upload {
            UploadMode::Monolithic => {
                let b = match body {
                    BlobBody::Bytes(b) => ReqBody::Bytes(b),
                    BlobBody::Stream(s) => ReqBody::Once(Some(s)),
                };
                (location, Some(b))
            }
            UploadMode::Chunked { chunk_size } => {
                let loc = self
                    .patch_chunks(r, location, chunk_size.max(1), body.into_stream())
                    .await?;
                (loc, None)
            }
        };
        url.query_pairs_mut()
            .append_pair("digest", &digest.to_string());
        let mut req = Req::new(Method::PUT, url, r.registry(), Scope::push(r.repository()))
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .transfer(size);
        if let Some(b) = put_body {
            req = req.body(b);
        }
        let resp = check(self.send(req).await?).await?;
        if resp.status() != StatusCode::CREATED && !resp.status().is_success() {
            return Err(OciError::Protocol {
                url: redact_url(resp.url()),
                reason: format!("blob upload ended with HTTP {}", resp.status().as_u16()),
            });
        }
        tracing::debug!(target = %r.name(), %digest, size, "blob uploaded");
        Ok(())
    }

    async fn start_upload(&self, r: &Reference) -> Result<Url, OciError> {
        let url = self.repo_url(r, "blobs/uploads/");
        let resp = check(
            self.send(Req::new(
                Method::POST,
                url,
                r.registry(),
                Scope::push(r.repository()),
            ))
            .await?,
        )
        .await?;
        self.upload_location(r, resp.url(), resp.headers())
    }

    /// Where the response of `from` says the upload continues. A registry
    /// reached over HTTPS cannot move it to plain HTTP.
    fn upload_location(
        &self,
        r: &Reference,
        from: &Url,
        headers: &HeaderMap,
    ) -> Result<Url, OciError> {
        let next = header_str(headers, header::LOCATION.as_str())
            .and_then(|l| from.join(l).ok())
            .ok_or_else(|| OciError::Protocol {
                url: redact_url(from),
                reason: "upload response without a usable Location".into(),
            })?;
        let https = self.base(r.registry(), r.api_host()).scheme() == "https";
        if https && next.scheme() != "https" {
            return Err(OciError::InsecureUpload {
                registry: r.registry().to_owned(),
                url: redact_url(&next),
            });
        }
        Ok(next)
    }

    async fn patch_chunks(
        &self,
        r: &Reference,
        mut location: Url,
        chunk_size: usize,
        mut stream: BoxStream<'static, Result<Bytes, OciError>>,
    ) -> Result<Url, OciError> {
        let mut offset = 0u64;
        let mut buf = BytesMut::with_capacity(chunk_size.min(64 * 1024 * 1024));
        let mut ended = false;
        while !ended {
            while buf.len() < chunk_size {
                if let Some(chunk) = stream.next().await {
                    buf.extend_from_slice(&chunk?);
                } else {
                    ended = true;
                    break;
                }
            }
            while buf.len() >= chunk_size || (ended && !buf.is_empty()) {
                let take = buf.len().min(chunk_size);
                let chunk = buf.split_to(take).freeze();
                let end = offset + chunk.len() as u64 - 1;
                let req = Req::new(
                    Method::PATCH,
                    location.clone(),
                    r.registry(),
                    Scope::push(r.repository()),
                )
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .header(header::CONTENT_RANGE, &format!("{offset}-{end}"))
                .transfer(chunk.len() as u64);
                let resp = check(self.send(req.body(ReqBody::Bytes(chunk))).await?).await?;
                offset = end + 1;
                if resp.headers().contains_key(header::LOCATION) {
                    location = self.upload_location(r, resp.url(), resp.headers())?;
                }
            }
        }
        Ok(location)
    }

    // ---- listings -------------------------------------------------------

    /// All tags of `r`'s repository, following `Link` pagination.
    pub async fn list_tags(&self, r: &Reference) -> Result<Vec<String>, OciError> {
        #[derive(serde::Deserialize)]
        struct Tags {
            #[serde(default)]
            tags: Option<Vec<String>>,
        }
        let mut url = self.repo_url(r, "tags/list");
        url.query_pairs_mut()
            .append_pair("n", &PAGE_SIZE.to_string());
        let mut out = Vec::new();
        self.paginate(
            url,
            r.registry(),
            &Scope::pull(r.repository()),
            |body, shown| {
                let t: Tags = serde_json::from_slice(body).map_err(|e| OciError::Protocol {
                    url: shown.to_owned(),
                    reason: format!("bad tag list: {e}"),
                })?;
                out.extend(t.tags.unwrap_or_default());
                Ok(())
            },
        )
        .await?;
        Ok(out)
    }

    /// All repositories of `registry` (`_catalog`), following pagination.
    pub async fn catalog(&self, registry: &str) -> Result<Vec<String>, OciError> {
        #[derive(serde::Deserialize)]
        struct Catalog {
            #[serde(default)]
            repositories: Option<Vec<String>>,
        }
        let mut url = self
            .registry_base(registry)?
            .join("_catalog")
            .expect("static path");
        url.query_pairs_mut()
            .append_pair("n", &PAGE_SIZE.to_string());
        let mut out = Vec::new();
        self.paginate(url, registry, &Scope::catalog(), |body, shown| {
            let c: Catalog = serde_json::from_slice(body).map_err(|e| OciError::Protocol {
                url: shown.to_owned(),
                reason: format!("bad catalog: {e}"),
            })?;
            out.extend(c.repositories.unwrap_or_default());
            Ok(())
        })
        .await?;
        Ok(out)
    }

    async fn paginate(
        &self,
        first: Url,
        registry: &str,
        scope: &Scope,
        mut page: impl FnMut(&[u8], &str) -> Result<(), OciError>,
    ) -> Result<(), OciError> {
        let mut next = Some(first);
        let mut pages = 0u32;
        while let Some(url) = next.take() {
            pages += 1;
            if pages > 10_000 {
                return Err(OciError::Protocol {
                    url: redact_url(&url),
                    reason: "too many pages".into(),
                });
            }
            let shown = redact_url(&url);
            let resp = check(
                self.send(Req::new(Method::GET, url.clone(), registry, scope.clone()))
                    .await?,
            )
            .await?;
            next = header_str(resp.headers(), header::LINK.as_str())
                .and_then(next_link)
                .and_then(|l| url.join(&l).ok());
            if let Some(n) = &next
                && n.origin() != url.origin()
            {
                return Err(OciError::Protocol {
                    url: shown,
                    reason: "pagination link points to another origin".into(),
                });
            }
            let body = read_limited(resp, MAX_LIST_BODY, &shown).await?;
            page(&body, &shown)?;
        }
        Ok(())
    }
}

/// Content of a blob upload.
pub(crate) enum BlobBody {
    Bytes(Bytes),
    Stream(BoxStream<'static, Result<Bytes, OciError>>),
}

impl BlobBody {
    fn into_stream(self) -> BoxStream<'static, Result<Bytes, OciError>> {
        match self {
            Self::Bytes(b) => futures::stream::once(async move { Ok(b) }).boxed(),
            Self::Stream(s) => s,
        }
    }
}

/// A blob being downloaded, verified while it streams.
pub struct BlobStream {
    inner: BoxStream<'static, reqwest::Result<Bytes>>,
    hasher: Option<Hasher>,
    expected: Digest,
    size: Option<u64>,
    limit: Option<u64>,
    read: u64,
    url: String,
    what: String,
    done: bool,
}

impl fmt::Debug for BlobStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlobStream")
            .field("expected", &self.expected)
            .field("size", &self.size)
            .field("read", &self.read)
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

impl Stream for BlobStream {
    type Item = Result<Bytes, OciError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        if this.done {
            return Poll::Ready(None);
        }
        match this.inner.poll_next_unpin(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Some(Ok(chunk))) => {
                this.read += chunk.len() as u64;
                if let Some(limit) = this.limit
                    && this.read > limit
                {
                    this.done = true;
                    return Poll::Ready(Some(Err(match this.size {
                        Some(expected) => OciError::SizeMismatch {
                            what: this.what.clone(),
                            expected,
                            actual: this.read,
                        },
                        None => OciError::TooLarge {
                            what: this.what.clone(),
                            limit,
                        },
                    })));
                }
                if let Some(h) = &mut this.hasher {
                    h.update(&chunk);
                }
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(e))) => {
                this.done = true;
                Poll::Ready(Some(Err(OciError::Transport {
                    url: this.url.clone(),
                    source: e.without_url(),
                })))
            }
            Poll::Ready(None) => {
                this.done = true;
                if let Some(expected) = this.size
                    && this.read != expected
                {
                    return Poll::Ready(Some(Err(OciError::SizeMismatch {
                        what: this.what.clone(),
                        expected,
                        actual: this.read,
                    })));
                }
                let actual = this.hasher.take().map(Hasher::finish);
                match actual {
                    Some(a) if a == this.expected => Poll::Ready(None),
                    Some(a) => Poll::Ready(Some(Err(OciError::DigestMismatch {
                        what: this.what.clone(),
                        expected: this.expected.to_string(),
                        actual: a.to_string(),
                    }))),
                    None => Poll::Ready(None),
                }
            }
        }
    }
}

/// The `Basic` value of a login. The password is masked in output from now
/// on, not from when it was read: an auth file also holds logins of
/// registries kiti never talks to, whose passwords may be common words.
fn basic(c: &Credentials) -> String {
    c.mask();
    let raw = format!("{}:{}", c.username, c.password.expose_secret());
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(raw)
    )
}

/// Map a non-success response to an error (with the registry's messages).
async fn check(resp: reqwest::Response) -> Result<reqwest::Response, OciError> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let url = redact_url(resp.url());
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return Err(OciError::Unauthorized {
            url,
            status: status.as_u16(),
        });
    }
    let text = read_limited(resp, MAX_ERROR_BODY, &url);
    let detail = tokio::time::timeout(ERROR_BODY_TIMEOUT, text)
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|b| error_detail(&b));
    Err(OciError::HttpStatus {
        url,
        status: status.as_u16(),
        detail,
    })
}

/// `CODE: message; …` from a distribution error body.
fn error_detail(body: &[u8]) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Body {
        errors: Vec<E>,
    }
    #[derive(serde::Deserialize)]
    struct E {
        #[serde(default)]
        code: String,
        #[serde(default)]
        message: String,
    }
    let b: Body = serde_json::from_slice(body).ok()?;
    let s = b
        .errors
        .iter()
        .take(5)
        .map(|e| {
            format!(
                "{}: {}",
                e.code,
                e.message.chars().take(200).collect::<String>()
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    (!s.is_empty()).then_some(s)
}

async fn read_limited(resp: reqwest::Response, limit: u64, shown: &str) -> Result<Bytes, OciError> {
    read_limited_as(resp, limit, shown, || format!("response from `{shown}`")).await
}

async fn read_limited_as(
    resp: reqwest::Response,
    limit: u64,
    shown: &str,
    what: impl Fn() -> String,
) -> Result<Bytes, OciError> {
    if resp.content_length().is_some_and(|n| n > limit) {
        return Err(OciError::TooLarge {
            what: what(),
            limit,
        });
    }
    let mut buf = BytesMut::new();
    let mut s = resp.bytes_stream();
    while let Some(chunk) = s.next().await {
        let chunk = chunk.map_err(|e| OciError::Transport {
            url: shown.to_owned(),
            source: e.without_url(),
        })?;
        if (buf.len() + chunk.len()) as u64 > limit {
            return Err(OciError::TooLarge {
                what: what(),
                limit,
            });
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf.freeze())
}

fn header_str<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

/// The `rel="next"` target of a `Link` header.
fn next_link(link: &str) -> Option<String> {
    link.split(',').find_map(|part| {
        let (target, params) = part.trim().split_once(';')?;
        let target = target.trim().strip_prefix('<')?.strip_suffix('>')?;
        params
            .split(';')
            .any(|p| {
                let p = p.trim().replace(' ', "");
                p == "rel=\"next\"" || p == "rel=next"
            })
            .then(|| target.to_owned())
    })
}

/// `Retry-After` in delta-seconds form; HTTP dates are ignored.
fn retry_after(resp: &reqwest::Response) -> Option<Duration> {
    header_str(resp.headers(), header::RETRY_AFTER.as_str())?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

fn random_u64() -> u64 {
    use std::hash::BuildHasher;
    std::collections::hash_map::RandomState::new().hash_one(std::time::SystemTime::now())
}

#[cfg(unix)]
fn set_public_mode(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(std::fs::Permissions::from_mode(kiti_core::fs::MODE_PUBLIC))
}

#[cfg(not(unix))]
fn set_public_mode(_file: &std::fs::File) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_header() {
        assert_eq!(
            next_link(r#"</v2/_catalog?last=b&n=2>; rel="next""#).as_deref(),
            Some("/v2/_catalog?last=b&n=2")
        );
        assert_eq!(
            next_link(r#"<https://x/a>; rel="prev", <https://x/b>; rel=next"#).as_deref(),
            Some("https://x/b")
        );
        assert_eq!(next_link("garbage"), None);
    }

    #[test]
    fn error_details() {
        let body =
            br#"{"errors":[{"code":"MANIFEST_UNKNOWN","message":"manifest unknown","detail":{}}]}"#;
        assert_eq!(
            error_detail(body).as_deref(),
            Some("MANIFEST_UNKNOWN: manifest unknown")
        );
        assert_eq!(error_detail(b"<html>"), None);
    }

    #[test]
    fn upload_locations() {
        let c = Client::new(ClientOptions {
            plain_http: vec!["plain:5000".into()],
            proxy: ProxyConfig::Direct,
            ..ClientOptions::default()
        })
        .unwrap();
        let at = |registry: &str, location: &str| {
            let r = Reference::new(registry, "a/b").unwrap();
            let headers = HeaderMap::from_iter([(header::LOCATION, location.parse().unwrap())]);
            c.upload_location(&r, &c.repo_url(&r, "blobs/uploads/"), &headers)
        };
        let home = |registry: &str| c.registry_base(registry).unwrap().origin();
        // The registry's own origin, whichever way it is written.
        for (registry, location) in [
            ("r.example", "/v2/a/b/blobs/uploads/1"),
            ("r.example", "https://r.example:443/v2/a/b/blobs/uploads/1"),
            ("r.example:443", "https://r.example/v2/a/b/blobs/uploads/1"),
            ("R.example:5000", "https://r.example:5000/up/1"),
            ("plain:5000", "http://plain:5000/up/1"),
            ("docker.io", "https://registry-1.docker.io/up/1"),
            ("index.docker.io", "/up/1"),
        ] {
            let url = at(registry, location).unwrap();
            assert_eq!(url.origin(), home(registry), "{registry} {location}");
        }
        // Allowed, but another origin.
        for (registry, location) in [
            ("r.example", "https://store.example/up/1"),
            ("r.example", "https://r.example:8443/up/1"),
            ("plain:5000", "https://plain:5000/up/1"),
            ("plain:5000", "http://store:5000/up/1"),
        ] {
            let url = at(registry, location).unwrap();
            assert_ne!(url.origin(), home(registry), "{registry} {location}");
        }
        // Never from HTTPS to plain HTTP.
        for location in ["http://r.example/up/1?s=x", "http://r.example:443/up/1?s=x"] {
            let err = at("r.example", location).unwrap_err();
            assert!(matches!(err, OciError::InsecureUpload { .. }), "{err:?}");
            assert!(!err.is_transient());
            assert!(!err.to_string().contains("s=x"), "{err}");
        }
    }

    #[test]
    fn options_debug_hides_credentials() {
        let mut opts = ClientOptions::default();
        opts.credentials.insert(
            "r".into(),
            Credentials::new("u", SecretString::from("s3cret".to_owned())),
        );
        let s = format!("{opts:?}");
        assert!(!s.contains("s3cret"));
        assert!(s.contains("credentials_for"));
    }
}

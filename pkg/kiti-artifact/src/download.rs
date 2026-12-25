// SPDX-License-Identifier: Apache-2.0
//! Digest-verified downloads with retries.
//!
//! A download streams into a temporary file created in the destination's
//! directory while being hashed. Only when the digest matches is the file
//! given mode `0644` and renamed over the destination, so a reader never
//! observes a partial or unverified artifact. On any failure the temporary
//! file is removed.

use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::Url;

use crate::digest::{Hasher, hash_file};
use crate::{ArtifactError, Digest, Result};
use crate::{ProxyConfig, configure_proxy};

/// Progress callback: `(bytes downloaded so far, total if known)`.
///
/// Called after every chunk of every attempt; a retry restarts from zero.
pub type ProgressFn = Arc<dyn Fn(u64, Option<u64>) + Send + Sync>;

/// Configuration for a [`Downloader`].
#[derive(Clone)]
pub struct DownloaderOptions {
    /// Timeout for establishing a TCP/TLS connection.
    pub connect_timeout: Duration,
    /// Maximum time without receiving data on an established request.
    pub read_timeout: Duration,
    /// Optional deadline for a whole [`Downloader::fetch`], retries included.
    pub deadline: Option<Duration>,
    /// Total number of attempts (1 = no retries).
    pub max_attempts: u32,
    /// Backoff before the second attempt; doubles for each further one.
    pub initial_backoff: Duration,
    /// Cap for the backoff and for honored `Retry-After` values.
    pub max_backoff: Duration,
    /// Reject artifacts larger than this many bytes.
    pub max_size: Option<u64>,
    /// Extra PEM CA certificates trusted in addition to the system roots
    /// (for private mirrors).
    pub extra_ca_pem: Option<Vec<u8>>,
    /// Optional progress callback.
    pub progress: Option<ProgressFn>,
    pub proxy: ProxyConfig,
    /// Hosts (`host[:port]`), domains and CIDRs always reached directly.
    pub no_proxy: Vec<String>,
}

impl Default for DownloaderOptions {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(15),
            read_timeout: Duration::from_mins(1),
            deadline: None,
            max_attempts: 4,
            initial_backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(30),
            max_size: None,
            extra_ca_pem: None,
            progress: None,
            proxy: ProxyConfig::Env,
            no_proxy: Vec::new(),
        }
    }
}

impl fmt::Debug for DownloaderOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DownloaderOptions")
            .field("connect_timeout", &self.connect_timeout)
            .field("read_timeout", &self.read_timeout)
            .field("deadline", &self.deadline)
            .field("max_attempts", &self.max_attempts)
            .field("initial_backoff", &self.initial_backoff)
            .field("max_backoff", &self.max_backoff)
            .field("max_size", &self.max_size)
            .field("extra_ca_pem", &self.extra_ca_pem.as_ref().map(Vec::len))
            .field("progress", &self.progress.is_some())
            .field("proxy", &self.proxy)
            .field("no_proxy", &self.no_proxy)
            .finish()
    }
}

/// What [`Downloader::fetch`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchOutcome {
    /// The artifact was fetched and verified; `bytes` were written.
    Downloaded { bytes: u64 },
    /// The destination already held content with the expected digest.
    AlreadyPresent,
}

/// HTTP(S) and `file://` downloader that verifies digests.
///
/// Cheap to clone; clones share the connection pool.
#[derive(Clone, Debug)]
pub struct Downloader {
    client: reqwest::Client,
    opts: DownloaderOptions,
}

/// Whether and how a failed attempt may be retried.
#[derive(Clone, Copy, Debug)]
enum Retry {
    No,
    Backoff,
    After(Duration),
}

#[derive(Debug)]
struct Failure {
    error: ArtifactError,
    retry: Retry,
}

impl From<ArtifactError> for Failure {
    fn from(error: ArtifactError) -> Self {
        Self {
            error,
            retry: Retry::No,
        }
    }
}

impl Downloader {
    /// Build a downloader. Proxies follow [`DownloaderOptions::proxy`]
    /// (by default the standard `HTTPS_PROXY`, `HTTP_PROXY`, `NO_PROXY`, …).
    pub fn new(opts: DownloaderOptions) -> Result<Self> {
        kiti_core::tls::ensure_crypto_provider();
        let mut builder = reqwest::Client::builder()
            .user_agent(format!("kiti/{}", kiti_core::VERSION))
            .connect_timeout(opts.connect_timeout)
            .read_timeout(opts.read_timeout);
        if let Some(pem) = &opts.extra_ca_pem {
            let certs = reqwest::Certificate::from_pem_bundle(pem).map_err(|e| {
                ArtifactError::InvalidCaBundle {
                    reason: e.to_string(),
                }
            })?;
            if certs.is_empty() {
                return Err(ArtifactError::InvalidCaBundle {
                    reason: "no certificates found".into(),
                });
            }
            builder = builder.tls_certs_merge(certs);
        }
        builder = configure_proxy(builder, &opts.proxy, &opts.no_proxy, |k| {
            std::env::var(k).ok()
        })
        .map_err(|reason| ArtifactError::Proxy { reason })?;
        let client = builder
            .build()
            .map_err(|e| ArtifactError::Client(e.without_url()))?;
        Ok(Self { client, opts })
    }

    pub fn options(&self) -> &DownloaderOptions {
        &self.opts
    }

    /// Fetch `url` into `dest`, verifying it against `expected`.
    ///
    /// If `dest` already exists with the expected digest nothing is
    /// downloaded. Otherwise the content is streamed to a temporary file
    /// next to `dest` and atomically renamed into place after verification.
    /// Missing parent directories of `dest` are created.
    pub async fn fetch(&self, url: &Url, expected: &Digest, dest: &Path) -> Result<FetchOutcome> {
        let shown = redact_url(url);
        if !matches!(url.scheme(), "http" | "https" | "file") {
            return Err(ArtifactError::UnsupportedUrl {
                url: shown,
                reason: "unsupported scheme",
            });
        }
        if is_present(dest, expected).await? {
            tracing::debug!(url = %shown, dest = %dest.display(), "artifact already present");
            return Ok(FetchOutcome::AlreadyPresent);
        }
        let dir = dest
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|e| ArtifactError::io(dir, e))?;

        let work = self.fetch_with_retries(url, &shown, expected, dest, dir);
        let bytes =
            match self.opts.deadline {
                Some(after) => tokio::time::timeout(after, work).await.map_err(|_| {
                    ArtifactError::Deadline {
                        url: shown.clone(),
                        after,
                    }
                })??,
                None => work.await?,
            };
        tracing::info!(url = %shown, dest = %dest.display(), bytes, "artifact downloaded");
        Ok(FetchOutcome::Downloaded { bytes })
    }

    /// GET `url` (HTTP(S), at most `limit` bytes) into memory without a
    /// digest. Only for content whose authenticity the caller checks by
    /// other means before using it, such as a signed index.
    pub async fn fetch_signed(&self, url: &Url, limit: u64) -> Result<Vec<u8>> {
        let shown = redact_url(url);
        if !matches!(url.scheme(), "http" | "https") {
            return Err(ArtifactError::UnsupportedUrl {
                url: shown,
                reason: "unsupported scheme",
            });
        }
        let mut attempt: u32 = 1;
        loop {
            let error = match self.attempt_signed(url, &shown, limit).await {
                Ok(body) => return Ok(body),
                Err(Failure {
                    retry: Retry::No,
                    error,
                }) => return Err(error),
                Err(f) if attempt >= self.opts.max_attempts => return Err(f.error),
                Err(f) => f.error,
            };
            let delay = self.backoff(attempt);
            tracing::warn!(url = %shown, attempt, error = %error, "download attempt failed; retrying");
            tokio::time::sleep(delay).await;
            attempt += 1;
        }
    }

    async fn attempt_signed(&self, url: &Url, shown: &str, limit: u64) -> Result<Vec<u8>, Failure> {
        let resp = self
            .client
            .get(url.clone())
            .send()
            .await
            .map_err(|e| transport(shown, e))?;
        let status = resp.status();
        if !status.is_success() {
            let retry = match status.as_u16() {
                408 | 429 | 500..=599 => Retry::Backoff,
                _ => Retry::No,
            };
            let error = ArtifactError::HttpStatus {
                url: shown.to_owned(),
                status: status.as_u16(),
            };
            return Err(Failure { error, retry });
        }
        let too_large = || ArtifactError::TooLarge {
            url: shown.to_owned(),
            limit,
        };
        if resp.content_length().is_some_and(|n| n > limit) {
            return Err(too_large().into());
        }
        let mut body = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| transport(shown, e))?;
            if (body.len() + chunk.len()) as u64 > limit {
                return Err(too_large().into());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    async fn fetch_with_retries(
        &self,
        url: &Url,
        shown: &str,
        expected: &Digest,
        dest: &Path,
        dir: &Path,
    ) -> Result<u64> {
        let mut attempt: u32 = 1;
        loop {
            let result = if url.scheme() == "file" {
                self.attempt_file(url, shown, expected, dest, dir).await
            } else {
                self.attempt_http(url, shown, expected, dest, dir).await
            };
            let Failure { error, retry } = match result {
                Ok(bytes) => return Ok(bytes),
                Err(f) => f,
            };
            let delay = match retry {
                Retry::No => return Err(error),
                _ if attempt >= self.opts.max_attempts => return Err(error),
                Retry::Backoff => self.backoff(attempt),
                Retry::After(d) => d.min(self.opts.max_backoff),
            };
            tracing::warn!(
                url = %shown, attempt, delay_ms = delay.as_millis(), error = %error,
                "download attempt failed; retrying"
            );
            tokio::time::sleep(delay).await;
            attempt += 1;
        }
    }

    async fn attempt_http(
        &self,
        url: &Url,
        shown: &str,
        expected: &Digest,
        dest: &Path,
        dir: &Path,
    ) -> Result<u64, Failure> {
        let resp = self
            .client
            .get(url.clone())
            .send()
            .await
            .map_err(|e| transport(shown, e))?;
        let status = resp.status();
        if !status.is_success() {
            let retry_after = retry_after(&resp);
            let retry = match status.as_u16() {
                408 | 429 | 500..=599 => retry_after.map_or(Retry::Backoff, Retry::After),
                _ => Retry::No,
            };
            let error = ArtifactError::HttpStatus {
                url: shown.to_owned(),
                status: status.as_u16(),
            };
            return Err(Failure { error, retry });
        }
        let total = resp.content_length();
        self.check_size(shown, total.unwrap_or(0))?;

        let mut sink = Sink::create(dir, expected)?;
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| transport(shown, e))?;
            self.check_size(shown, sink.written + chunk.len() as u64)?;
            sink.write(&chunk).await?;
            self.report(sink.written, total);
        }
        Ok(sink.finish(shown, expected, dest).await?)
    }

    async fn attempt_file(
        &self,
        url: &Url,
        shown: &str,
        expected: &Digest,
        dest: &Path,
        dir: &Path,
    ) -> Result<u64, Failure> {
        let src = url
            .to_file_path()
            .map_err(|()| ArtifactError::UnsupportedUrl {
                url: shown.to_owned(),
                reason: "not a local absolute file path",
            })?;
        let mut file = tokio::fs::File::open(&src)
            .await
            .map_err(|e| ArtifactError::io(&src, e))?;
        let total = file
            .metadata()
            .await
            .map_err(|e| ArtifactError::io(&src, e))?
            .len();
        self.check_size(shown, total)?;

        let mut sink = Sink::create(dir, expected)?;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = file
                .read(&mut buf)
                .await
                .map_err(|e| ArtifactError::io(&src, e))?;
            if n == 0 {
                break;
            }
            self.check_size(shown, sink.written + n as u64)?;
            sink.write(&buf[..n]).await?;
            self.report(sink.written, Some(total));
        }
        Ok(sink.finish(shown, expected, dest).await?)
    }

    fn check_size(&self, shown: &str, size: u64) -> Result<(), ArtifactError> {
        match self.opts.max_size {
            Some(limit) if size > limit => Err(ArtifactError::TooLarge {
                url: shown.to_owned(),
                limit,
            }),
            _ => Ok(()),
        }
    }

    fn report(&self, done: u64, total: Option<u64>) {
        if let Some(progress) = &self.opts.progress {
            progress(done, total);
        }
    }

    /// Exponential backoff with jitter in `[d/2, d]`, capped at `max_backoff`.
    fn backoff(&self, attempt: u32) -> Duration {
        let exp = attempt.saturating_sub(1).min(20);
        let full = self
            .opts
            .initial_backoff
            .saturating_mul(1 << exp)
            .min(self.opts.max_backoff);
        let ms = u64::try_from(full.as_millis()).unwrap_or(u64::MAX);
        let half = ms / 2;
        Duration::from_millis(half + random_u64() % (half + 1))
    }
}

/// Render `url` for errors and logs: user info is replaced by `redacted`,
/// the query (which often carries signed tokens) by `redacted`, and the
/// fragment is dropped.
pub fn redact_url(url: &Url) -> String {
    let mut u = url.clone();
    if !u.username().is_empty() {
        let _ = u.set_username("redacted");
    }
    if u.password().is_some() {
        let _ = u.set_password(Some("redacted"));
    }
    if u.query().is_some() {
        u.set_query(Some("redacted"));
    }
    u.set_fragment(None);
    u.to_string()
}

fn transport(shown: &str, e: reqwest::Error) -> Failure {
    let retry = if e.is_connect() || e.is_timeout() || e.is_request() || e.is_body() {
        Retry::Backoff
    } else {
        Retry::No
    };
    let error = ArtifactError::Transport {
        url: shown.to_owned(),
        source: e.without_url(),
    };
    Failure { error, retry }
}

/// `Retry-After` in delta-seconds form; HTTP dates are ignored.
fn retry_after(resp: &reqwest::Response) -> Option<Duration> {
    let value = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?;
    value.trim().parse::<u64>().ok().map(Duration::from_secs)
}

fn random_u64() -> u64 {
    use std::hash::BuildHasher;
    std::collections::hash_map::RandomState::new().hash_one(std::time::SystemTime::now())
}

async fn is_present(dest: &Path, expected: &Digest) -> Result<bool> {
    match tokio::fs::metadata(dest).await {
        Ok(m) if m.is_file() => {}
        Ok(_) => return Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(ArtifactError::io(dest, e)),
    }
    let actual = hash_file(dest, expected.algorithm())
        .await
        .map_err(|e| ArtifactError::io(dest, e))?;
    if actual == *expected {
        Ok(true)
    } else {
        tracing::debug!(dest = %dest.display(), "existing file has a different digest; replacing");
        Ok(false)
    }
}

/// Temporary file being filled and hashed. Dropping it removes the file.
struct Sink {
    tmp: tempfile::NamedTempFile,
    writer: tokio::io::BufWriter<tokio::fs::File>,
    hasher: Hasher,
    written: u64,
}

impl Sink {
    fn create(dir: &Path, expected: &Digest) -> Result<Self> {
        let tmp = tempfile::Builder::new()
            .prefix(".kiti-dl-")
            .tempfile_in(dir)
            .map_err(|e| ArtifactError::io(dir, e))?;
        let std_file = tmp
            .as_file()
            .try_clone()
            .map_err(|e| ArtifactError::io(tmp.path(), e))?;
        let writer =
            tokio::io::BufWriter::with_capacity(64 * 1024, tokio::fs::File::from_std(std_file));
        Ok(Self {
            tmp,
            writer,
            hasher: Hasher::new(expected.algorithm()),
            written: 0,
        })
    }

    async fn write(&mut self, data: &[u8]) -> Result<()> {
        self.hasher.update(data);
        self.writer
            .write_all(data)
            .await
            .map_err(|e| ArtifactError::io(self.tmp.path(), e))?;
        self.written += data.len() as u64;
        Ok(())
    }

    async fn finish(mut self, shown: &str, expected: &Digest, dest: &Path) -> Result<u64> {
        let tmp_path = self.tmp.path().to_path_buf();
        let io = |e| ArtifactError::io(&tmp_path, e);
        self.writer.flush().await.map_err(io)?;
        self.writer.get_mut().sync_all().await.map_err(io)?;
        drop(self.writer);

        let actual = self.hasher.finish();
        if actual != *expected {
            return Err(ArtifactError::DigestMismatch {
                url: shown.to_owned(),
                expected: expected.to_string(),
                actual: actual.to_string(),
            });
        }
        set_public_mode(self.tmp.as_file()).map_err(io)?;
        self.tmp
            .persist(dest)
            .map_err(|e| ArtifactError::io(dest, e.error))?;
        Ok(self.written)
    }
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

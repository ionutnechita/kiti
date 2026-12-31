// SPDX-License-Identifier: Apache-2.0
//! Copying images, indexes and OCI artifacts between registries.
//!
//! A copy walks the source manifest tree and pushes, bottom-up, every blob,
//! every child manifest (by digest) and finally the top manifest (by the
//! target's tag, or by digest). Manifests are pushed byte-for-byte, so
//! digests are preserved and a mirror can be pulled by the upstream digest.
//!
//! **Idempotent:** a manifest the target already has (by digest) is skipped
//! with everything below it, and a blob the target has is skipped. A
//! manifest counts as present only when every manifest and blob it refers
//! to is in the target too, which costs a request each on the target.
//!
//! **Offline:** the target is looked at first. A source pinned by digest
//! that is complete there costs no request on the source. A source named by
//! tag costs one `HEAD`; when nothing answers (no name resolution, no route,
//! connection refused, a timeout, for the registry or the proxy to it), the
//! image the target has under that tag is accepted with a warning. Any
//! answer is final: from the registry, from its token server, from a proxy
//! (which may refuse the login or report a bad gateway), or a TLS handshake
//! that fails. A client remembers the registries that did not answer and
//! does not wait for them again before accepting another mirrored tag, until
//! a request for an image that is not mirrored gets an answer.
//!
//! **Concurrent:** child manifests and blobs are processed concurrently; at
//! most [`CopyOptions::concurrency`] blob transfers run at once. A blob
//! shared by several children is transferred once.
//!
//! **Blobs** stream from source to target without touching the disk, hashed
//! on the way: content that does not match its descriptor aborts the upload
//! (and the target registry verifies the digest again). Within the same
//! registry a cross-repository mount is tried first. A failed transfer is
//! retried from scratch.
//!
//! **Platform subsets:** copying [`Platforms::All`] pushes the original
//! index, so its digest equals the upstream one. When
//! [`Platforms::List`] selects only some children of an index, kiti writes a
//! *filtered index* containing only the copied children (with any
//! attestation manifests that refer to them) and pushes that under the
//! target tag. Its digest differs from upstream, which the report shows
//! ([`CopyReport::filtered`]). Pushing the original index instead would
//! leave references to manifests the mirror does not have, so pulls for the
//! other platforms would fail late with "manifest unknown" and some
//! registries refuse such an index outright. When the list happens to
//! select every child, the original index is pushed unchanged. An image
//! manifest (not an index) is copied as is whatever the platform list.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use futures::{StreamExt, TryStreamExt};
use kiti_artifact::Digest;
use tokio::sync::{OnceCell, Semaphore};
use url::Url;

use crate::client::BlobBody;
use crate::manifest::{Descriptor, ImageManifest, Manifest, ManifestKind, Platform};
use crate::{Client, OciError, Reference};

const ATTESTATION_TYPE: &str = "vnd.docker.reference.type";
const ATTESTATION_DIGEST: &str = "vnd.docker.reference.digest";

const MIRRORED_EARLIER: &str =
    "the source registry cannot be reached; using the image mirrored earlier under this tag";

/// Which children of an index to copy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Platforms {
    #[default]
    All,
    List(Vec<Platform>),
}

/// Options for [`Client::copy`].
#[derive(Clone, Debug)]
pub struct CopyOptions {
    pub platforms: Platforms,
    /// Maximum concurrent blob transfers (at least 1).
    pub concurrency: usize,
}

impl Default for CopyOptions {
    fn default() -> Self {
        Self {
            platforms: Platforms::All,
            concurrency: 4,
        }
    }
}

/// What a copy did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyReport {
    /// The target, pinned to the pushed top manifest's digest.
    pub target: Reference,
    /// Digest of the top manifest in the target.
    pub digest: Digest,
    /// Digest of the source's top manifest (equal to `digest` unless
    /// `filtered`, and also when the source could not be reached).
    pub source_digest: Digest,
    /// Whether a filtered index was written (see the module docs).
    pub filtered: bool,
    pub manifests_copied: u64,
    pub manifests_skipped: u64,
    pub blobs_copied: u64,
    pub blobs_mounted: u64,
    pub blobs_skipped: u64,
    /// Bytes uploaded (blobs and manifests).
    pub bytes_copied: u64,
    /// Bytes not transferred because the target had them. A manifest found
    /// complete in the target counts its own size only.
    pub bytes_skipped: u64,
}

#[derive(Debug, Default)]
struct Counters {
    manifests_copied: AtomicU64,
    manifests_skipped: AtomicU64,
    blobs_copied: AtomicU64,
    blobs_mounted: AtomicU64,
    blobs_skipped: AtomicU64,
    bytes_copied: AtomicU64,
    bytes_skipped: AtomicU64,
}

fn add(c: &AtomicU64, n: u64) {
    c.fetch_add(n, Ordering::Relaxed);
}

struct Job<'a> {
    client: &'a Client,
    src: Reference,
    dst: Reference,
    concurrency: usize,
    transfers: Semaphore,
    blobs: Mutex<HashMap<Digest, Arc<OnceCell<()>>>>,
    counters: Counters,
}

impl Client {
    /// Copy the image, index or artifact `src` to `dst`, with every
    /// referenced manifest and blob. See the [module docs](crate::copy).
    ///
    /// `dst` names the target repository and, by its tag, the tag to push;
    /// a `dst` without a tag gets the source's tag, or is pushed by digest
    /// when the source has none.
    pub async fn copy(
        &self,
        src: &Reference,
        dst: &Reference,
        opts: &CopyOptions,
    ) -> Result<CopyReport, OciError> {
        let concurrency = opts.concurrency.max(1);
        let job = Job {
            client: self,
            src: src.repo_only(),
            dst: dst.repo_only(),
            concurrency,
            transfers: Semaphore::new(concurrency),
            blobs: Mutex::new(HashMap::new()),
            counters: Counters::default(),
        };
        let tag = dst.tag().or(src.tag()).map(str::to_owned);
        let target = match &tag {
            Some(t) => job.dst.clone().with_tag(t)?,
            None => job.dst.clone(),
        };

        let known_digest = if let Some(d) = src.digest() {
            Some(d.clone())
        } else {
            let silent = self.unreachable().contains(src.registry());
            if silent
                && let Ok(Some(report)) =
                    Box::pin(job.already_tagged(&target, &opts.platforms)).await
            {
                tracing::warn!(source = %src, digest = %report.digest, "{MIRRORED_EARLIER}");
                return Ok(report);
            }
            let head = self.head_manifest(src).await;
            if head.is_ok() {
                self.unreachable().remove(src.registry());
            }
            match head {
                Ok(Some(head)) => head.digest,
                Ok(None) => {
                    return Err(OciError::NotFound {
                        what: format!("manifest {src}"),
                    });
                }
                Err(e) => {
                    let Some(cause) =
                        unreachable_cause(&e, &self.base(src.registry(), src.api_host()))
                    else {
                        return Err(e);
                    };
                    self.unreachable().insert(src.registry().to_owned());
                    let Ok(Some(report)) =
                        Box::pin(job.already_tagged(&target, &opts.platforms)).await
                    else {
                        return Err(e);
                    };
                    tracing::warn!(source = %src, digest = %report.digest, error = %e, %cause, "{MIRRORED_EARLIER}");
                    return Ok(report);
                }
            }
        };
        if let Some(d) = &known_digest
            && let Some(report) = Box::pin(job.already_there(&target, d, &opts.platforms)).await?
        {
            return Ok(report);
        }

        let source = match &known_digest {
            Some(d) => {
                self.get_manifest(&job.src.clone().with_digest(d.clone()))
                    .await?
            }
            None => self.get_manifest(src).await?,
        };
        let source_digest = source.digest.clone();
        let (top, filtered) = match source.parse()? {
            ManifestKind::Image(m) => {
                job.copy_image(&m).await?;
                (source, false)
            }
            ManifestKind::Index(index) => {
                let selected = select(&index.manifests, &opts.platforms);
                if selected.is_empty() {
                    return Err(OciError::NoMatchingPlatform {
                        what: src.to_string(),
                    });
                }
                // Collected first: a lazy `map` closure in the stream makes
                // the future fail `Send` checks (higher-ranked lifetimes).
                let jobs: Vec<_> = selected.iter().map(|d| job.ensure_manifest(d)).collect();
                futures::stream::iter(jobs)
                    .buffer_unordered(concurrency)
                    .try_collect::<Vec<()>>()
                    .await?;
                if selected.len() == index.manifests.len() {
                    (source, false)
                } else {
                    (filtered_index(&source, &selected)?, true)
                }
            }
        };

        let pushed_target = match &tag {
            Some(_) => target.clone(),
            None => target.clone().with_digest(top.digest.clone()),
        };
        let current = if tag.is_some() {
            self.head_manifest(&pushed_target)
                .await?
                .and_then(|h| h.digest)
        } else {
            self.head_manifest(&pushed_target)
                .await?
                .map(|_| top.digest.clone())
        };
        if current.as_ref() == Some(&top.digest) {
            add(&job.counters.manifests_skipped, 1);
            add(&job.counters.bytes_skipped, top.size());
        } else {
            self.push_manifest(&pushed_target, &top).await?;
            add(&job.counters.manifests_copied, 1);
            add(&job.counters.bytes_copied, top.size());
        }
        tracing::info!(source = %src, target = %target, digest = %top.digest, filtered, "copied");
        Ok(job.report(target, top.digest, source_digest, filtered))
    }
}

impl Job<'_> {
    fn report(
        &self,
        target: Reference,
        digest: Digest,
        source_digest: Digest,
        filtered: bool,
    ) -> CopyReport {
        let c = &self.counters;
        let get = |a: &AtomicU64| a.load(Ordering::Relaxed);
        CopyReport {
            target: target.with_digest(digest.clone()),
            digest,
            source_digest,
            filtered,
            manifests_copied: get(&c.manifests_copied),
            manifests_skipped: get(&c.manifests_skipped),
            blobs_copied: get(&c.blobs_copied),
            blobs_mounted: get(&c.blobs_mounted),
            blobs_skipped: get(&c.blobs_skipped),
            bytes_copied: get(&c.bytes_copied),
            bytes_skipped: get(&c.bytes_skipped),
        }
    }

    /// The fast path: the target already has `digest` with all its content;
    /// tag it if needed. `None` also when `platforms` asks for only a part
    /// of it.
    async fn already_there(
        &self,
        target: &Reference,
        digest: &Digest,
        platforms: &Platforms,
    ) -> Result<Option<CopyReport>, OciError> {
        let by_digest = target.clone().without_tag().with_digest(digest.clone());
        let Some(m) = self.complete_manifest(&by_digest).await? else {
            return Ok(None);
        };
        if let ManifestKind::Index(index) = m.parse()?
            && select(&index.manifests, platforms).len() != index.manifests.len()
        {
            return Ok(None);
        }
        if target.tag().is_some() {
            let tagged = self
                .client
                .head_manifest(target)
                .await?
                .and_then(|h| h.digest);
            if tagged.as_ref() != Some(digest) {
                // Content is complete in the target; only the tag is missing.
                self.client.push_manifest(target, &m).await?;
                add(&self.counters.manifests_copied, 1);
                add(&self.counters.bytes_copied, m.size());
                return Ok(Some(self.report(
                    target.clone(),
                    digest.clone(),
                    digest.clone(),
                    false,
                )));
            }
        }
        add(&self.counters.manifests_skipped, 1);
        add(&self.counters.bytes_skipped, m.size());
        Ok(Some(self.report(
            target.clone(),
            digest.clone(),
            digest.clone(),
            false,
        )))
    }

    /// The image the target has under `target`'s tag, when it is complete
    /// and serves every platform asked for.
    async fn already_tagged(
        &self,
        target: &Reference,
        platforms: &Platforms,
    ) -> Result<Option<CopyReport>, OciError> {
        if target.tag().is_none() {
            return Ok(None);
        }
        let Some(m) = self.complete_manifest(target).await? else {
            return Ok(None);
        };
        if let (ManifestKind::Index(index), Platforms::List(wanted)) = (m.parse()?, platforms)
            && !wanted.iter().all(|w| {
                index
                    .manifests
                    .iter()
                    .any(|d| d.platform.as_ref().is_some_and(|p| w.matches(p)))
            })
        {
            return Ok(None);
        }
        add(&self.counters.manifests_skipped, 1);
        add(&self.counters.bytes_skipped, m.size());
        Ok(Some(self.report(
            target.clone(),
            m.digest.clone(),
            m.digest,
            false,
        )))
    }

    /// The manifest `r` of the target, when the target also has everything
    /// it refers to: registries may accept an index without its children,
    /// or lose blobs.
    async fn complete_manifest(&self, r: &Reference) -> Result<Option<Manifest>, OciError> {
        let m = {
            let _permit = self.permit().await;
            match self.client.get_manifest(r).await {
                Ok(m) => m,
                Err(OciError::NotFound { .. }) => return Ok(None),
                Err(e) => return Err(e),
            }
        };
        let complete = match m.parse()? {
            ManifestKind::Image(image) => {
                let mut seen = HashSet::new();
                let jobs: Vec<_> = image
                    .blobs()
                    .filter(|d| seen.insert(d.digest.clone()))
                    .map(|d| self.has_blob(d.digest.clone()))
                    .collect();
                self.all(jobs).await?
            }
            ManifestKind::Index(index) => {
                let jobs: Vec<_> = index
                    .manifests
                    .iter()
                    .map(|d| {
                        let child = self.dst.clone().with_digest(d.digest.clone());
                        Box::pin(async move { Ok(self.complete_manifest(&child).await?.is_some()) })
                    })
                    .collect();
                self.all(jobs).await?
            }
        };
        Ok(complete.then_some(m))
    }

    async fn has_blob(&self, digest: Digest) -> Result<bool, OciError> {
        let _permit = self.permit().await;
        Ok(self.client.head_blob(&self.dst, &digest).await?.is_some())
    }

    /// Whether every check holds; stops at the first that does not.
    async fn all<F>(&self, checks: Vec<F>) -> Result<bool, OciError>
    where
        F: Future<Output = Result<bool, OciError>>,
    {
        futures::stream::iter(checks)
            .buffer_unordered(self.concurrency)
            .try_all(std::future::ready)
            .await
    }

    async fn permit(&self) -> tokio::sync::SemaphorePermit<'_> {
        self.transfers
            .acquire()
            .await
            .expect("semaphore is never closed")
    }

    /// Make sure the target has the child manifest `desc` and its content.
    async fn ensure_manifest(&self, desc: &Descriptor) -> Result<(), OciError> {
        let in_dst = self.dst.clone().with_digest(desc.digest.clone());
        if self.complete_manifest(&in_dst).await?.is_some() {
            add(&self.counters.manifests_skipped, 1);
            add(&self.counters.bytes_skipped, desc.size);
            return Ok(());
        }
        let m = self
            .client
            .get_manifest(&self.src.clone().with_digest(desc.digest.clone()))
            .await?;
        if m.size() != desc.size {
            return Err(OciError::SizeMismatch {
                what: format!("manifest {}", desc.digest),
                expected: desc.size,
                actual: m.size(),
            });
        }
        match m.parse()? {
            ManifestKind::Image(img) => self.copy_image(&img).await?,
            ManifestKind::Index(idx) => {
                // Nested indexes are copied whole.
                let children = idx.manifests;
                let jobs: Vec<_> = children
                    .iter()
                    .map(|d| Box::pin(self.ensure_manifest(d)))
                    .collect();
                futures::stream::iter(jobs)
                    .buffer_unordered(self.concurrency)
                    .try_collect::<Vec<()>>()
                    .await?;
            }
        }
        self.client.push_manifest(&in_dst.without_tag(), &m).await?;
        add(&self.counters.manifests_copied, 1);
        add(&self.counters.bytes_copied, m.size());
        Ok(())
    }

    async fn copy_image(&self, m: &ImageManifest) -> Result<(), OciError> {
        let mut seen = HashSet::new();
        let blobs: Vec<&Descriptor> = m
            .blobs()
            .filter(|d| seen.insert(d.digest.clone()))
            .collect();
        let jobs: Vec<_> = blobs.into_iter().map(|d| self.ensure_blob(d)).collect();
        futures::stream::iter(jobs)
            .buffer_unordered(self.concurrency)
            .try_collect::<Vec<()>>()
            .await?;
        Ok(())
    }

    /// Transfer one blob at most once per copy.
    async fn ensure_blob(&self, desc: &Descriptor) -> Result<(), OciError> {
        let cell = {
            let mut map = self
                .blobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.entry(desc.digest.clone()).or_default().clone()
        };
        cell.get_or_try_init(|| self.transfer_blob(desc)).await?;
        Ok(())
    }

    async fn transfer_blob(&self, desc: &Descriptor) -> Result<(), OciError> {
        let _permit = self.permit().await;
        let c = self.client;
        if c.head_blob(&self.dst, &desc.digest).await?.is_some() {
            add(&self.counters.blobs_skipped, 1);
            add(&self.counters.bytes_skipped, desc.size);
            return Ok(());
        }
        if self.src.registry() == self.dst.registry()
            && self.src.repository() != self.dst.repository()
            && c.mount_blob(&self.dst, &desc.digest, &self.src)
                .await
                .unwrap_or(false)
        {
            add(&self.counters.blobs_mounted, 1);
            return Ok(());
        }
        let max = c.options().max_attempts.max(1);
        let mut attempt = 1;
        loop {
            match self.stream_blob(desc).await {
                Ok(()) => break,
                Err(e) if attempt < max && e.is_transient() => {
                    tracing::warn!(digest = %desc.digest, attempt, error = %e, "blob transfer failed; retrying");
                    tokio::time::sleep(
                        c.options()
                            .initial_backoff
                            .saturating_mul(1 << attempt.min(10))
                            .min(c.options().max_backoff),
                    )
                    .await;
                    attempt += 1;
                }
                Err(e) => return Err(e),
            }
        }
        add(&self.counters.blobs_copied, 1);
        add(&self.counters.bytes_copied, desc.size);
        Ok(())
    }

    async fn stream_blob(&self, desc: &Descriptor) -> Result<(), OciError> {
        let source = self
            .client
            .get_blob(&self.src, &desc.digest, Some(desc.size))
            .await?;
        // The verification error of the source, if any, is kept here: the
        // HTTP stack would only report a generic body error for the upload.
        let failure: Arc<Mutex<Option<OciError>>> = Arc::default();
        let slot = failure.clone();
        let stream = source
            .map(move |item| {
                item.map_err(|e| {
                    let msg = e.to_string();
                    *slot
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(e);
                    OciError::Protocol {
                        url: String::new(),
                        reason: msg,
                    }
                })
            })
            .boxed();
        let result = self
            .client
            .upload(&self.dst, &desc.digest, desc.size, BlobBody::Stream(stream))
            .await;
        match result {
            Ok(()) => Ok(()),
            Err(e) => Err(failure
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
                .unwrap_or(e)),
        }
    }
}

/// The root cause of `e` when it means that nothing answered for the
/// registry at `registry`; `None` for everything else, so that a
/// misconfiguration (a proxy login, a certificate) is reported and not taken
/// for a missing network. A proxy's refusal does not say why, so 502 and 504 count as
/// answers like 403 and 407.
fn unreachable_cause(e: &OciError, registry: &Url) -> Option<String> {
    use std::io::ErrorKind;
    let OciError::Transport { url, source } = e else {
        return None;
    };
    // Not the registry but its token server: the registry did answer.
    if !url.starts_with(registry.as_str()) {
        return None;
    }
    let chain = || std::iter::successors(Some(source as &dyn std::error::Error), |e| e.source());
    let silent = |e: &(dyn std::error::Error + 'static)| {
        // The type is private; it wraps whatever the resolver returned.
        e.to_string() == "dns error"
            || e.downcast_ref::<std::io::Error>().is_some_and(|e| {
                matches!(
                    e.kind(),
                    ErrorKind::ConnectionRefused
                        | ErrorKind::HostUnreachable
                        | ErrorKind::NetworkUnreachable
                        | ErrorKind::NetworkDown
                )
            })
    };
    (source.is_timeout() || chain().any(silent))
        .then(|| chain().last().map(ToString::to_string).unwrap_or_default())
}

/// Children of an index to copy.
fn select(children: &[Descriptor], platforms: &Platforms) -> Vec<Descriptor> {
    let Platforms::List(wanted) = platforms else {
        return children.to_vec();
    };
    let matches = |d: &Descriptor| {
        d.platform
            .as_ref()
            .is_some_and(|p| wanted.iter().any(|w| w.matches(p)))
    };
    let kept: HashSet<String> = children
        .iter()
        .filter(|d| matches(d))
        .map(|d| d.digest.to_string())
        .collect();
    children
        .iter()
        .filter(|d| {
            matches(d)
                || (d.annotations.get(ATTESTATION_TYPE).map(String::as_str)
                    == Some("attestation-manifest")
                    && d.annotations
                        .get(ATTESTATION_DIGEST)
                        .is_some_and(|r| kept.contains(r)))
        })
        .cloned()
        .collect()
}

/// `source` with only the `selected` children, other fields untouched.
fn filtered_index(source: &Manifest, selected: &[Descriptor]) -> Result<Manifest, OciError> {
    let keep: HashSet<String> = selected.iter().map(|d| d.digest.to_string()).collect();
    let mut doc: serde_json::Value = serde_json::from_slice(&source.bytes)
        .map_err(|e| OciError::invalid_manifest(source.digest.to_string(), e))?;
    let list = doc
        .get_mut("manifests")
        .and_then(serde_json::Value::as_array_mut)
        .ok_or_else(|| {
            OciError::invalid_manifest(source.digest.to_string(), "no `manifests` array")
        })?;
    list.retain(|m| {
        m.get("digest")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|d| keep.contains(d))
    });
    let bytes = serde_json::to_vec_pretty(&doc)
        .map_err(|e| OciError::invalid_manifest(source.digest.to_string(), e))?;
    let mut m = Manifest::from_bytes(Bytes::from(bytes), Some(&source.media_type))?;
    m.media_type.clone_from(&source.media_type);
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desc(
        digest_byte: char,
        platform: Option<&str>,
        annotations: &[(&str, String)],
    ) -> Descriptor {
        Descriptor {
            media_type: crate::manifest::OCI_MANIFEST.into(),
            digest: format!("sha256:{}", digest_byte.to_string().repeat(64))
                .parse()
                .unwrap(),
            size: 1,
            platform: platform.map(|p| p.parse().unwrap()),
            artifact_type: None,
            annotations: annotations
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
        }
    }

    #[test]
    fn select_keeps_matching_and_their_attestations() {
        let amd = desc('a', Some("linux/amd64"), &[]);
        let arm = desc('b', Some("linux/arm64/v8"), &[]);
        let att = |c, of: &Descriptor| {
            desc(
                c,
                Some("unknown/unknown"),
                &[
                    (ATTESTATION_TYPE, "attestation-manifest".into()),
                    (ATTESTATION_DIGEST, of.digest.to_string()),
                ],
            )
        };
        let children = vec![amd.clone(), arm.clone(), att('c', &amd), att('d', &arm)];
        let got = select(
            &children,
            &Platforms::List(vec!["linux/amd64".parse().unwrap()]),
        );
        assert_eq!(got, vec![amd, children[2].clone()]);
        assert_eq!(select(&children, &Platforms::All).len(), 4);
        assert!(
            select(
                &children,
                &Platforms::List(vec!["windows/amd64".parse().unwrap()])
            )
            .is_empty()
        );
    }

    #[test]
    fn filtered_index_drops_children() {
        let a = desc('a', Some("linux/amd64"), &[]);
        let b = desc('b', Some("linux/arm64"), &[]);
        let doc = serde_json::json!({
            "schemaVersion": 2,
            "mediaType": crate::manifest::OCI_INDEX,
            "manifests": [
                {"mediaType": a.media_type, "digest": a.digest.to_string(), "size": 1, "platform": {"os": "linux", "architecture": "amd64"}},
                {"mediaType": b.media_type, "digest": b.digest.to_string(), "size": 1, "platform": {"os": "linux", "architecture": "arm64"}}
            ],
            "annotations": {"x": "y"}
        });
        let src =
            Manifest::from_bytes(Bytes::from(serde_json::to_vec(&doc).unwrap()), None).unwrap();
        let f = filtered_index(&src, std::slice::from_ref(&a)).unwrap();
        assert_ne!(f.digest, src.digest);
        let ManifestKind::Index(i) = f.parse().unwrap() else {
            panic!("not an index")
        };
        assert_eq!(i.manifests, vec![a]);
        assert!(String::from_utf8_lossy(&f.bytes).contains("\"x\""));
    }
}

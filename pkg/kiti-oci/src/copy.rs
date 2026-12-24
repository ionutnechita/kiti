// SPDX-License-Identifier: Apache-2.0
//! Copying images, indexes and OCI artifacts between registries.
//!
//! A copy walks the source manifest tree and pushes, bottom-up, every blob,
//! every child manifest (by digest) and finally the top manifest (by the
//! target's tag, or by digest). Manifests are pushed byte-for-byte, so
//! digests are preserved and a mirror can be pulled by the upstream digest.
//!
//! **Idempotent:** a manifest the target already has (by digest) is skipped
//! with everything below it, a blob the target has is skipped, and a top
//! manifest already tagged correctly costs two `HEAD` requests on the
//! source and target and no `GET` at all.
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

use crate::client::BlobBody;
use crate::manifest::{Descriptor, ImageManifest, Manifest, ManifestKind, Platform};
use crate::{Client, OciError, Reference};

const ATTESTATION_TYPE: &str = "vnd.docker.reference.type";
const ATTESTATION_DIGEST: &str = "vnd.docker.reference.digest";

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
    /// `filtered`).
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
    /// in the target counts its own size only, as its children are not
    /// inspected.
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

        let head = self
            .head_manifest(src)
            .await?
            .ok_or_else(|| OciError::NotFound {
                what: format!("manifest {src}"),
            })?;
        let known_digest = src.digest().cloned().or(head.digest);
        let may_filter = matches!(opts.platforms, Platforms::List(_))
            && head
                .media_type
                .as_deref()
                .is_none_or(crate::manifest::is_index);

        if let (Some(d), false) = (&known_digest, may_filter)
            && let Some(report) = job.already_there(&target, d, head.size).await?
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

    /// The fast path: the target already has `digest`; tag it if needed.
    async fn already_there(
        &self,
        target: &Reference,
        digest: &Digest,
        size: Option<u64>,
    ) -> Result<Option<CopyReport>, OciError> {
        let by_digest = target.clone().without_tag().with_digest(digest.clone());
        if self.client.head_manifest(&by_digest).await?.is_none() {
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
                let m = self.client.get_manifest(&by_digest).await?;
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
        add(&self.counters.bytes_skipped, size.unwrap_or(0));
        Ok(Some(self.report(
            target.clone(),
            digest.clone(),
            digest.clone(),
            false,
        )))
    }

    /// Make sure the target has the child manifest `desc` and its content.
    async fn ensure_manifest(&self, desc: &Descriptor) -> Result<(), OciError> {
        let in_dst = self.dst.clone().with_digest(desc.digest.clone());
        if self.client.head_manifest(&in_dst).await?.is_some() {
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
        let _permit = self
            .transfers
            .acquire()
            .await
            .expect("semaphore is never closed");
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

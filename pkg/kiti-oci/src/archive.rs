// SPDX-License-Identifier: Apache-2.0
//! Image archives on disk: OCI image layouts (directory or tarball) and
//! `docker save` tarballs, pushed into a registry.
//!
//! Every blob is verified against its digest before it is pushed. OCI
//! layouts (including those `docker save` writes since Docker 25) keep their
//! manifests byte for byte, so digest-pinned references keep working. Older
//! `docker save` tarballs carry no manifest: kiti writes a Docker schema 2
//! manifest over the uncompressed layers (checked against the config's
//! `diff_ids`), so such an image keeps its tag but not its registry digest.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use bytes::Bytes;
use futures::StreamExt;
use kiti_artifact::{Algorithm, ArtifactError, Digest, ExtractOptions, Hasher};
use serde::Deserialize;
use tokio::io::AsyncReadExt;

use crate::client::BlobBody;
use crate::manifest::{DOCKER_MANIFEST, MANIFEST_MEDIA_TYPES};
use crate::{Client, Descriptor, Manifest, ManifestKind, OciError, PushOutcome, Reference};

/// Annotation with the full image name (containerd, Docker 25+).
const IMAGE_NAME: &str = "io.containerd.image.name";
/// OCI annotation with a tag or a full reference.
const REF_NAME: &str = "org.opencontainers.image.ref.name";
const DOCKER_CONFIG: &str = "application/vnd.docker.container.image.v1+json";
const DOCKER_LAYER: &str = "application/vnd.docker.image.rootfs.diff.tar";

/// Indexes below an entry of `index.json`. Tools write one; kiti pushes no
/// image that needs more.
const MAX_INDEX_DEPTH: usize = 8;
/// Longest JSON file read from an archive (bytes). Registries accept
/// manifests of about 4 MiB.
const MAX_JSON: u64 = 16 << 20;
/// JSON read from one archive in total (bytes); manifests stay in memory.
const MAX_JSON_TOTAL: u64 = 256 << 20;

/// One image of an archive.
#[derive(Clone, Debug)]
pub struct ArchiveImage {
    /// The name recorded in the archive (`docker.io/library/nginx:1.27`,
    /// `nginx:1.27`, or only a tag), if any.
    pub name: Option<String>,
    /// The top manifest (an image manifest or an index).
    pub manifest: Manifest,
}

/// An opened archive. Tarballs are unpacked into a private temporary
/// directory that lives as long as this value.
#[derive(Debug)]
pub struct ImageArchive {
    source: PathBuf,
    images: Vec<ArchiveImage>,
    /// Blobs by digest.
    blobs: HashMap<Digest, PathBuf>,
    /// Manifests (by digest) available to resolve index children.
    manifests: HashMap<Digest, Manifest>,
    _tmp: Option<tempfile::TempDir>,
}

#[derive(Deserialize)]
struct Index {
    manifests: Vec<Descriptor>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SaveEntry {
    config: String,
    #[serde(default)]
    repo_tags: Option<Vec<String>>,
    layers: Vec<String>,
}

#[derive(Deserialize)]
struct ConfigRootfs {
    rootfs: Rootfs,
}

#[derive(Deserialize)]
struct Rootfs {
    diff_ids: Vec<String>,
}

/// How much an archive of `len` bytes may unpack to. A plain tar cannot
/// unpack to more than its own size, however large it is; a compressed one
/// stays below the default, which guards against decompression bombs.
fn unpack_limit(len: u64) -> u64 {
    len.max(ExtractOptions::default().max_total_bytes)
}

fn unpack_error(e: &ArtifactError) -> String {
    match e {
        ArtifactError::ArchiveLimit {
            what: "total unpacked bytes",
            ..
        } => format!(
            "{e}; if it is compressed, decompress it with `gunzip` first: \
             an uncompressed tarball has no such limit"
        ),
        _ => e.to_string(),
    }
}

fn bad(source: &Path, reason: impl Into<String>) -> OciError {
    OciError::InvalidArchive {
        path: source.to_owned(),
        reason: reason.into(),
    }
}

/// Reads until its [`Unpacking`] is dropped.
struct Stoppable<R> {
    inner: R,
    stop: Arc<AtomicBool>,
    _done: mpsc::Sender<()>,
}

impl<R: std::io::Read> std::io::Read for Stoppable<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("interrupted"));
        }
        self.inner.read(buf)
    }
}

/// Stops an unpacking thread when dropped, and waits for it: it would bring
/// back the directory that is deleted next.
struct Unpacking {
    stop: Arc<AtomicBool>,
    done: mpsc::Receiver<()>,
}

impl Drop for Unpacking {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Not for ever: it may wait for a pipe.
        let _ = self.done.recv_timeout(Duration::from_secs(1));
    }
}

fn unpacking<R>(inner: R) -> (Stoppable<R>, Unpacking) {
    let stop = Arc::new(AtomicBool::new(false));
    let (running, done) = mpsc::channel();
    let reader = Stoppable {
        inner,
        stop: Arc::clone(&stop),
        _done: running,
    };
    (reader, Unpacking { stop, done })
}

/// Reads the JSON files of one archive, within [`MAX_JSON_TOTAL`].
struct JsonFiles {
    left: u64,
}

impl JsonFiles {
    async fn read(&mut self, source: &Path, path: &Path) -> Result<Vec<u8>, OciError> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let io = |e: std::io::Error| bad(source, format!("{name}: {e}"));
        let max = MAX_JSON.min(self.left);
        let file = tokio::fs::File::open(path).await.map_err(io)?;
        let mut data = Vec::new();
        file.take(max + 1)
            .read_to_end(&mut data)
            .await
            .map_err(io)?;
        let size = data.len() as u64;
        if size > MAX_JSON {
            return Err(bad(
                source,
                format!("{name} is larger than {} MiB", MAX_JSON >> 20),
            ));
        }
        if size > max {
            return Err(bad(
                source,
                format!(
                    "its manifests and configs are together larger than {} MiB",
                    MAX_JSON_TOTAL >> 20
                ),
            ));
        }
        self.left -= size;
        Ok(data)
    }

    async fn parse<T: serde::de::DeserializeOwned>(
        &mut self,
        source: &Path,
        path: &Path,
    ) -> Result<T, OciError> {
        let data = self.read(source, path).await?;
        serde_json::from_slice(&data).map_err(|e| {
            bad(
                source,
                format!(
                    "{}: {e}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                ),
            )
        })
    }
}

impl ImageArchive {
    /// Open an OCI layout directory, or a (optionally gzip) tarball holding
    /// an OCI layout or `docker save` output. `scratch` is where tarballs
    /// are unpacked (a private temporary directory is created inside).
    pub async fn open(path: &Path, scratch: &Path) -> Result<Self, OciError> {
        let meta = tokio::fs::metadata(path)
            .await
            .map_err(|e| bad(path, e.to_string()))?;
        let (root, tmp) = if meta.is_dir() {
            (path.to_owned(), None)
        } else {
            let tmp = tempfile::Builder::new()
                .prefix("kiti-import-")
                .tempdir_in(scratch)
                .map_err(|e| bad(path, format!("cannot create a scratch directory: {e}")))?;
            let dest = tmp.path().to_owned();
            let opts = ExtractOptions {
                // `docker save` links identical layers.
                allow_links: true,
                max_entries: 1_000_000,
                max_total_bytes: unpack_limit(meta.len()),
                ..ExtractOptions::default()
            };
            let file = tokio::fs::File::open(path)
                .await
                .map_err(|e| bad(path, e.to_string()))?;
            let (reader, _unpacking) = unpacking(file.into_std().await);
            tokio::task::spawn_blocking(move || {
                kiti_artifact::extract_tar_reader(reader, &dest, &opts)
            })
            .await
            .map_err(|e| bad(path, e.to_string()))?
            .map_err(|e| bad(path, unpack_error(&e)))?;
            (tmp.path().to_owned(), Some(tmp))
        };
        let mut a = Self {
            source: path.to_owned(),
            images: Vec::new(),
            blobs: HashMap::new(),
            manifests: HashMap::new(),
            _tmp: tmp,
        };
        let mut json = JsonFiles {
            left: MAX_JSON_TOTAL,
        };
        if root.join("index.json").is_file() {
            a.read_layout(&root, &mut json).await?;
        } else if root.join("manifest.json").is_file() {
            a.read_docker_save(&root, &mut json).await?;
        } else {
            return Err(bad(
                path,
                "neither an OCI layout (index.json) nor `docker save` output (manifest.json)",
            ));
        }
        if a.images.is_empty() {
            return Err(bad(path, "contains no image"));
        }
        Ok(a)
    }

    pub fn images(&self) -> &[ArchiveImage] {
        &self.images
    }

    async fn read_layout(&mut self, root: &Path, json: &mut JsonFiles) -> Result<(), OciError> {
        let index: Index = json.parse(&self.source, &root.join("index.json")).await?;
        let blobs = root.join("blobs");
        // Every blob of the layout, by its path name.
        let mut dirs = tokio::fs::read_dir(&blobs)
            .await
            .map_err(|e| bad(&self.source, format!("blobs/: {e}")))?;
        while let Some(alg) = dirs
            .next_entry()
            .await
            .map_err(|e| bad(&self.source, e.to_string()))?
        {
            let alg_name = alg.file_name().to_string_lossy().into_owned();
            let mut files = tokio::fs::read_dir(alg.path())
                .await
                .map_err(|e| bad(&self.source, e.to_string()))?;
            while let Some(f) = files
                .next_entry()
                .await
                .map_err(|e| bad(&self.source, e.to_string()))?
            {
                let name = format!("{alg_name}:{}", f.file_name().to_string_lossy());
                if let Ok(d) = name.parse::<Digest>() {
                    self.blobs.insert(d, f.path());
                }
            }
        }
        for desc in index.manifests {
            let m = self.load_manifest(&desc, json, 0).await?;
            let name = desc
                .annotations
                .get(IMAGE_NAME)
                .or_else(|| desc.annotations.get(REF_NAME))
                .cloned();
            self.images.push(ArchiveImage { name, manifest: m });
        }
        Ok(())
    }

    /// A manifest blob, verified, remembering it (and its present children).
    /// `depth` is the number of indexes above it.
    async fn load_manifest(
        &mut self,
        desc: &Descriptor,
        json: &mut JsonFiles,
        depth: usize,
    ) -> Result<Manifest, OciError> {
        if let Some(m) = self.manifests.get(&desc.digest) {
            return Ok(m.clone());
        }
        let path = self
            .blobs
            .get(&desc.digest)
            .ok_or_else(|| bad(&self.source, format!("manifest {} is missing", desc.digest)))?;
        let data = json.read(&self.source, path).await?;
        let actual = Digest::compute(desc.digest.algorithm(), &data);
        if actual != desc.digest {
            return Err(OciError::DigestMismatch {
                what: format!("manifest in {}", self.source.display()),
                expected: desc.digest.to_string(),
                actual: actual.to_string(),
            });
        }
        let media = MANIFEST_MEDIA_TYPES
            .contains(&desc.media_type.as_str())
            .then_some(desc.media_type.as_str());
        let m = Manifest::from_bytes(Bytes::from(data), media)?;
        if let ManifestKind::Index(idx) = m.parse()? {
            if depth == MAX_INDEX_DEPTH {
                return Err(bad(
                    &self.source,
                    format!("indexes are nested more than {MAX_INDEX_DEPTH} deep"),
                ));
            }
            for child in &idx.manifests {
                if self.blobs.contains_key(&child.digest)
                    && MANIFEST_MEDIA_TYPES.contains(&child.media_type.as_str())
                {
                    Box::pin(self.load_manifest(child, json, depth + 1)).await?;
                }
            }
        }
        self.manifests.insert(m.digest.clone(), m.clone());
        Ok(m)
    }

    async fn read_docker_save(
        &mut self,
        root: &Path,
        json: &mut JsonFiles,
    ) -> Result<(), OciError> {
        let entries: Vec<SaveEntry> = json
            .parse(&self.source, &root.join("manifest.json"))
            .await?;
        let mut layer_files = HashedFiles::default();
        for e in entries {
            let config_path = contained(&self.source, root, &e.config)?;
            let config = json.read(&self.source, &config_path).await?;
            let config_digest = Digest::compute(Algorithm::Sha256, &config);
            let stem = Path::new(&e.config)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if stem.len() == 64 && stem != config_digest.hex() {
                return Err(OciError::DigestMismatch {
                    what: format!("image config {}", e.config),
                    expected: format!("sha256:{stem}"),
                    actual: config_digest.to_string(),
                });
            }
            let rootfs: ConfigRootfs = serde_json::from_slice(&config)
                .map_err(|err| bad(&self.source, format!("{}: {err}", e.config)))?;
            if rootfs.rootfs.diff_ids.len() != e.layers.len() {
                return Err(bad(
                    &self.source,
                    format!("{}: layer count differs from the config", e.config),
                ));
            }
            let mut layers = Vec::new();
            for (layer, diff_id) in e.layers.iter().zip(&rootfs.rootfs.diff_ids) {
                let p = contained(&self.source, root, layer)?;
                let (digest, size) = layer_files
                    .hash(&p)
                    .await
                    .map_err(|err| bad(&self.source, format!("{layer}: {err}")))?;
                if digest.to_string() != *diff_id {
                    return Err(OciError::DigestMismatch {
                        what: format!("layer {layer}"),
                        expected: diff_id.clone(),
                        actual: digest.to_string(),
                    });
                }
                layers.push(serde_json::json!({
                    "mediaType": DOCKER_LAYER, "size": size, "digest": digest.to_string()
                }));
                self.blobs.insert(digest, p);
            }
            let doc = serde_json::json!({
                "schemaVersion": 2,
                "mediaType": DOCKER_MANIFEST,
                "config": {
                    "mediaType": DOCKER_CONFIG,
                    "size": config.len(),
                    "digest": config_digest.to_string(),
                },
                "layers": layers,
            });
            self.blobs.insert(config_digest, config_path);
            let manifest = Manifest::from_bytes(
                Bytes::from(serde_json::to_vec(&doc).expect("manifest serializes")),
                Some(DOCKER_MANIFEST),
            )?;
            let tags = e.repo_tags.unwrap_or_default();
            if tags.is_empty() {
                self.images.push(ArchiveImage {
                    name: None,
                    manifest,
                });
            } else {
                for t in tags {
                    self.images.push(ArchiveImage {
                        name: Some(t),
                        manifest: manifest.clone(),
                    });
                }
            }
        }
        Ok(())
    }
}

/// `rel` below `root`, refusing absolute paths and `..`.
fn contained(source: &Path, root: &Path, rel: &str) -> Result<PathBuf, OciError> {
    let p = Path::new(rel);
    if p.is_absolute()
        || p.components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(bad(source, format!("unsafe path `{rel}`")));
    }
    Ok(root.join(p))
}

/// Hashes each file once: images share layers, by name or by hard link.
#[derive(Default)]
struct HashedFiles(HashMap<(u64, u64), (Digest, u64)>);

impl HashedFiles {
    async fn hash(&mut self, path: &Path) -> std::io::Result<(Digest, u64)> {
        let meta = tokio::fs::metadata(path).await?;
        let file = (meta.dev(), meta.ino());
        if let Some(known) = self.0.get(&file) {
            return Ok(known.clone());
        }
        let new = hash_file(path).await?;
        self.0.insert(file, new.clone());
        Ok(new)
    }
}

pub(crate) async fn hash_file(path: &Path) -> std::io::Result<(Digest, u64)> {
    let mut f = tokio::fs::File::open(path).await?;
    let mut h = Hasher::new(Algorithm::Sha256);
    let mut buf = vec![0u8; 1 << 20];
    let mut size = 0u64;
    loop {
        let n = f.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        size += n as u64;
    }
    Ok((h.finish(), size))
}

/// An attestation manifest of an index (build provenance, SBOM).
fn is_attestation(d: &Descriptor) -> bool {
    d.annotations
        .get("vnd.docker.reference.type")
        .is_some_and(|t| t == "attestation-manifest")
        || d.platform
            .as_ref()
            .is_some_and(|p| p.os == "unknown" && p.architecture == "unknown")
}

/// What [`Client::push_archive_image`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    /// Digest of the manifest `dst` now points to.
    pub digest: Option<Digest>,
    pub blobs_uploaded: u64,
    pub bytes_uploaded: u64,
    /// Platforms of an index that were not in the archive (only the
    /// present ones were pushed).
    pub missing_platforms: usize,
}

impl Client {
    /// Upload the file at `path` as blob `digest` to `r`, unless it exists.
    /// The file is verified against `digest` first and streamed.
    pub async fn push_blob_file(
        &self,
        r: &Reference,
        digest: &Digest,
        path: &Path,
    ) -> Result<PushOutcome, OciError> {
        if self.head_blob(r, digest).await?.is_some() {
            return Ok(PushOutcome::Skipped);
        }
        let (actual, size) = hash_file(path).await.map_err(|e| OciError::io(path, e))?;
        if actual != *digest {
            return Err(OciError::DigestMismatch {
                what: format!("blob {}", path.display()),
                expected: digest.to_string(),
                actual: actual.to_string(),
            });
        }
        self.upload_file(r, digest, size, path).await?;
        Ok(PushOutcome::Uploaded { bytes: size })
    }

    /// Stream the file at `path`, whose digest and size are given, as a blob
    /// (no existence check).
    pub(crate) async fn upload_file(
        &self,
        r: &Reference,
        digest: &Digest,
        size: u64,
        path: &Path,
    ) -> Result<(), OciError> {
        let file = tokio::fs::File::open(path)
            .await
            .map_err(|e| OciError::io(path, e))?;
        let owned = path.to_owned();
        let stream = futures::stream::unfold(file, |mut f| async move {
            let mut buf = vec![0u8; 1 << 20];
            match f.read(&mut buf).await {
                Ok(0) => None,
                Ok(n) => {
                    buf.truncate(n);
                    Some((Ok(Bytes::from(buf)), f))
                }
                Err(e) => Some((Err(e), f)),
            }
        })
        .map(move |r| {
            r.map_err(|e| OciError::Io {
                path: owned.clone(),
                source: e,
            })
        })
        .boxed();
        self.upload(r, digest, size, BlobBody::Stream(stream)).await
    }

    /// Push `image` of `archive` (blobs, child manifests, the manifest) to
    /// `dst` (its tag, or its digest). An index whose platforms are only
    /// partly in the archive is replaced by its single present platform.
    pub async fn push_archive_image(
        &self,
        archive: &ImageArchive,
        image: &ArchiveImage,
        dst: &Reference,
    ) -> Result<ImportReport, OciError> {
        let mut report = ImportReport::default();
        let top = match image.manifest.parse()? {
            ManifestKind::Image(_) => image.manifest.clone(),
            ManifestKind::Index(idx) => {
                let present: Vec<&Manifest> = idx
                    .manifests
                    .iter()
                    .filter_map(|d| archive.manifests.get(&d.digest))
                    .collect();
                // Platforms (not attestations) the archive holds.
                let images: Vec<&Manifest> = idx
                    .manifests
                    .iter()
                    .filter(|d| !is_attestation(d))
                    .filter_map(|d| archive.manifests.get(&d.digest))
                    .collect();
                let platforms = idx.manifests.iter().filter(|d| !is_attestation(d)).count();
                if present.len() == idx.manifests.len() {
                    for child in &present {
                        self.push_manifest_tree(archive, child, dst, &mut report)
                            .await?;
                    }
                    image.manifest.clone()
                } else if let [one] = images.as_slice() {
                    report.missing_platforms = platforms - 1;
                    (*one).clone()
                } else {
                    return Err(bad(
                        &archive.source,
                        format!(
                            "index {} lists {platforms} platforms but holds {}; export one platform or all",
                            image.manifest.digest,
                            images.len()
                        ),
                    ));
                }
            }
        };
        if !top.is_index() {
            self.push_manifest_tree(archive, &top, dst, &mut report)
                .await?;
        }
        let target = match dst.tag() {
            Some(_) => dst.clone().without_digest(),
            None => dst.clone().with_digest(top.digest.clone()),
        };
        report.digest = Some(self.push_manifest(&target, &top).await?);
        Ok(report)
    }

    /// Blobs of an image manifest, then the manifest by digest.
    async fn push_manifest_tree(
        &self,
        archive: &ImageArchive,
        m: &Manifest,
        dst: &Reference,
        report: &mut ImportReport,
    ) -> Result<(), OciError> {
        let ManifestKind::Image(img) = m.parse()? else {
            return Err(bad(&archive.source, "nested indexes are not supported"));
        };
        let mut seen = std::collections::BTreeSet::new();
        for d in img.blobs() {
            if !seen.insert(d.digest.to_string()) {
                continue;
            }
            let path = archive
                .blobs
                .get(&d.digest)
                .ok_or_else(|| bad(&archive.source, format!("blob {} is missing", d.digest)))?;
            if let PushOutcome::Uploaded { bytes } =
                self.push_blob_file(dst, &d.digest, path).await?
            {
                report.blobs_uploaded += 1;
                report.bytes_uploaded += bytes;
            }
        }
        let by_digest = dst.clone().without_tag().with_digest(m.digest.clone());
        self.push_manifest(&by_digest, m).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(b: &[u8]) -> Digest {
        Digest::compute(Algorithm::Sha256, b)
    }

    /// A legacy `docker save` tarball with one layer, and its layer digest.
    fn docker_save(dir: &Path, corrupt: bool) -> (PathBuf, Digest) {
        let layer = b"layer-bytes-standing-in-for-a-tar".to_vec();
        let ld = sha(&layer);
        let config = serde_json::to_vec(&serde_json::json!({
            "architecture": "amd64", "os": "linux",
            "rootfs": {"type": "layers", "diff_ids": [ld.to_string()]}
        }))
        .unwrap();
        let cd = sha(&config);
        let manifest = serde_json::to_vec(&serde_json::json!([{
            "Config": format!("{}.json", cd.hex()),
            "RepoTags": ["example.org/team/app:1.0"],
            "Layers": ["abc/layer.tar"]
        }]))
        .unwrap();
        let path = dir.join("save.tar");
        let mut b = tar::Builder::new(std::fs::File::create(&path).unwrap());
        let mut add = |name: &str, data: &[u8]| {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, name, data).unwrap();
        };
        add("manifest.json", &manifest);
        add(&format!("{}.json", cd.hex()), &config);
        let mut l = layer.clone();
        if corrupt {
            l.push(b'!');
        }
        add("abc/layer.tar", &l);
        b.finish().unwrap();
        (path, ld)
    }

    #[tokio::test]
    async fn reads_docker_save_and_verifies_layers() {
        let d = tempfile::tempdir().unwrap();
        let (tar, layer) = docker_save(d.path(), false);
        let a = ImageArchive::open(&tar, d.path()).await.unwrap();
        assert_eq!(a.images().len(), 1);
        let img = &a.images()[0];
        assert_eq!(img.name.as_deref(), Some("example.org/team/app:1.0"));
        assert_eq!(img.manifest.media_type, DOCKER_MANIFEST);
        assert!(a.blobs.contains_key(&layer));

        let bad_dir = tempfile::tempdir().unwrap();
        let (tar, _) = docker_save(bad_dir.path(), true);
        let e = ImageArchive::open(&tar, bad_dir.path()).await.unwrap_err();
        assert!(matches!(e, OciError::DigestMismatch { .. }), "{e:?}");
    }

    #[tokio::test]
    async fn reads_oci_layout_and_rejects_tampering() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("layout");
        let blobs = root.join("blobs/sha256");
        std::fs::create_dir_all(&blobs).unwrap();
        let put = |data: &[u8]| {
            let dg = sha(data);
            std::fs::write(blobs.join(dg.hex()), data).unwrap();
            dg
        };
        let cfg = put(b"{}");
        let layer = put(b"layer");
        let m = serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 2,
            "mediaType": crate::manifest::OCI_MANIFEST,
            "config": {"mediaType": "application/vnd.oci.image.config.v1+json", "size": 2, "digest": cfg.to_string()},
            "layers": [{"mediaType": "application/vnd.oci.image.layer.v1.tar", "size": 5, "digest": layer.to_string()}]
        }))
        .unwrap();
        let md = put(&m);
        std::fs::write(root.join("oci-layout"), r#"{"imageLayoutVersion":"1.0.0"}"#).unwrap();
        std::fs::write(
            root.join("index.json"),
            serde_json::to_vec(&serde_json::json!({
                "schemaVersion": 2,
                "manifests": [{
                    "mediaType": crate::manifest::OCI_MANIFEST, "size": m.len(), "digest": md.to_string(),
                    "annotations": {IMAGE_NAME: "docker.io/library/app:2", REF_NAME: "2"}
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        let a = ImageArchive::open(&root, d.path()).await.unwrap();
        assert_eq!(
            a.images()[0].name.as_deref(),
            Some("docker.io/library/app:2")
        );
        assert_eq!(a.images()[0].manifest.digest, md);

        std::fs::write(blobs.join(md.hex()), b"tampered").unwrap();
        assert!(ImageArchive::open(&root, d.path()).await.is_err());
    }

    /// An OCI layout in `root` made of `put` blobs; its index lists `top`.
    struct Layout(PathBuf);

    impl Layout {
        fn new(root: PathBuf) -> Self {
            std::fs::create_dir_all(root.join("blobs/sha256")).unwrap();
            Self(root)
        }

        /// Store `doc` and return its descriptor.
        fn put(&self, media_type: &str, doc: &serde_json::Value) -> serde_json::Value {
            let data = serde_json::to_vec(doc).unwrap();
            let digest = sha(&data);
            std::fs::write(self.0.join("blobs/sha256").join(digest.hex()), &data).unwrap();
            serde_json::json!({"mediaType": media_type, "size": data.len(), "digest": digest.to_string()})
        }

        fn image(&self, n: usize) -> serde_json::Value {
            let config = self.put(
                "application/vnd.oci.image.config.v1+json",
                &serde_json::json!({"n": n}),
            );
            self.put(
                crate::manifest::OCI_MANIFEST,
                &serde_json::json!({"schemaVersion": 2, "config": config, "layers": []}),
            )
        }

        fn index(&self, manifests: &[serde_json::Value]) -> serde_json::Value {
            self.put(
                crate::manifest::OCI_INDEX,
                &serde_json::json!({"schemaVersion": 2, "manifests": manifests}),
            )
        }

        async fn open(&self, top: &[serde_json::Value]) -> Result<ImageArchive, OciError> {
            let index = serde_json::json!({"schemaVersion": 2, "manifests": top});
            std::fs::write(self.0.join("index.json"), index.to_string()).unwrap();
            let open = ImageArchive::open(&self.0, &self.0);
            tokio::time::timeout(std::time::Duration::from_secs(20), open)
                .await
                .expect("reading the archive takes too long")
        }
    }

    #[tokio::test]
    async fn an_index_with_attestations_is_read() {
        let d = tempfile::tempdir().unwrap();
        let l = Layout::new(d.path().join("layout"));
        let mut children = Vec::new();
        for (n, arch) in ["amd64", "arm64"].into_iter().enumerate() {
            let mut image = l.image(2 * n);
            image["platform"] = serde_json::json!({"os": "linux", "architecture": arch});
            let mut attestation = l.image(2 * n + 1);
            attestation["platform"] =
                serde_json::json!({"os": "unknown", "architecture": "unknown"});
            attestation["annotations"] = serde_json::json!({
                "vnd.docker.reference.type": "attestation-manifest",
                "vnd.docker.reference.digest": image["digest"]
            });
            children.extend([image, attestation]);
        }
        // Two tags of the same image.
        let top = l.index(&children);
        let a = l.open(&[top.clone(), top]).await.unwrap();
        assert_eq!(a.images().len(), 2);
        assert!(a.images().iter().all(|i| i.manifest.is_index()));
        assert_eq!(a.manifests.len(), 5);
    }

    #[tokio::test]
    async fn nested_indexes_are_visited_once_and_only_so_deep() {
        let d = tempfile::tempdir().unwrap();
        let l = Layout::new(d.path().join("layout"));
        let mut top = l.image(0);
        for _ in 0..MAX_INDEX_DEPTH {
            top = l.index(&vec![top; 50]);
        }
        let a = l.open(std::slice::from_ref(&top)).await.unwrap();
        assert_eq!(a.manifests.len(), MAX_INDEX_DEPTH + 1);
        for _ in 0..40 {
            top = l.index(&[top.clone(), top]);
        }
        let e = l.open(&[top]).await.unwrap_err();
        assert!(e.to_string().contains("nested"), "{e}");
    }

    #[tokio::test]
    async fn json_files_are_read_up_to_a_limit() {
        let d = tempfile::tempdir().unwrap();
        let l = Layout::new(d.path().join("layout"));
        // Sparse, like the zeros a small gzip stream unpacks to.
        for name in ["index.json", "manifest.json"] {
            let f = std::fs::File::create(l.0.join(name)).unwrap();
            f.set_len(MAX_JSON + 1).unwrap();
            let e = ImageArchive::open(&l.0, d.path()).await.unwrap_err();
            assert!(e.to_string().contains("larger than"), "{name}: {e}");
            std::fs::remove_file(l.0.join(name)).unwrap();
        }
        let big = l.image(1);
        let hex = big["digest"].as_str().unwrap().split_once(':').unwrap().1;
        let blob = l.0.join("blobs/sha256").join(hex);
        let f = std::fs::File::options().write(true).open(blob).unwrap();
        f.set_len(MAX_JSON + 1).unwrap();
        let e = l.open(&[big]).await.unwrap_err();
        assert!(e.to_string().contains("larger than"), "{e}");
    }

    #[tokio::test]
    async fn hard_links_of_a_layer_are_hashed_once() {
        let d = tempfile::tempdir().unwrap();
        let layer = d.path().join("0");
        std::fs::write(&layer, "layer").unwrap();
        let mut files = HashedFiles::default();
        for i in 0..300 {
            let link = d.path().join(i.to_string());
            if i > 0 {
                std::fs::hard_link(&layer, &link).unwrap();
            }
            let expected = (sha(b"layer"), 5);
            assert_eq!(files.hash(&link).await.unwrap(), expected);
        }
        assert_eq!(files.0.len(), 1);
        std::fs::write(d.path().join("other"), "other").unwrap();
        let other = files.hash(&d.path().join("other")).await.unwrap();
        assert_eq!(other, (sha(b"other"), 5));
    }

    #[tokio::test]
    async fn all_json_files_together_are_limited() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("f");
        std::fs::write(&file, "12345").unwrap();
        let mut json = JsonFiles { left: 12 };
        assert_eq!(json.read(d.path(), &file).await.unwrap(), b"12345");
        json.read(d.path(), &file).await.unwrap();
        let e = json.read(d.path(), &file).await.unwrap_err();
        assert!(e.to_string().contains("together"), "{e}");
    }

    #[test]
    fn archives_larger_than_the_default_limit() {
        let default = ExtractOptions::default().max_total_bytes;
        assert_eq!(unpack_limit(1024), default);
        // A plain tar cannot unpack to more than its own size.
        assert_eq!(unpack_limit(default + 1), default + 1);
        let e = ArtifactError::ArchiveLimit {
            what: "total unpacked bytes",
            limit: default,
        };
        assert!(unpack_error(&e).contains("gunzip"), "{}", unpack_error(&e));
    }

    #[test]
    fn contained_paths() {
        let s = Path::new("a.tar");
        assert!(contained(s, Path::new("/r"), "x/layer.tar").is_ok());
        assert!(contained(s, Path::new("/r"), "../etc/passwd").is_err());
        assert!(contained(s, Path::new("/r"), "/etc/passwd").is_err());
    }
}

// SPDX-License-Identifier: Apache-2.0
//! Arbitrary files as OCI artifacts: an OCI 1.1 image manifest with an
//! `artifactType`, the empty config and the file as its only layer, named by
//! `org.opencontainers.image.title`. Other OCI clients can pull it too.

use std::path::{Path, PathBuf};

use bytes::Bytes;
use kiti_artifact::{Algorithm, Digest};
use serde::{Serialize, Serializer};

use crate::archive::hash_file;
use crate::manifest::OCI_MANIFEST;
use crate::{Client, Manifest, OciError, PushOutcome, Reference};

/// `artifactType` of a pushed file.
pub const FILE_ARTIFACT: &str = "application/vnd.kiti.file.v1";
/// Media type of the layer holding the file.
pub const FILE_LAYER: &str = "application/octet-stream";
/// The empty JSON object OCI 1.1 defines as the config of artifacts without one.
const EMPTY_CONFIG: &str = "application/vnd.oci.empty.v1+json";
const EMPTY_JSON: &[u8] = b"{}";
const TITLE: &str = "org.opencontainers.image.title";

/// What [`Client::push_file`] did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PushedFile {
    /// Where the file now is.
    #[serde(serialize_with = "as_text")]
    pub target: Reference,
    /// Digest to pull it by: that of the artifact's manifest.
    #[serde(serialize_with = "as_text")]
    pub digest: Digest,
    /// Digest of the file itself.
    #[serde(serialize_with = "as_text")]
    pub file_digest: Digest,
    pub size: u64,
    /// The registry already had this file under this reference.
    pub up_to_date: bool,
}

/// What [`Client::pull_file`] wrote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PulledFile {
    #[serde(serialize_with = "as_text")]
    pub source: Reference,
    /// Digest of the artifact's manifest.
    #[serde(serialize_with = "as_text")]
    pub digest: Digest,
    pub path: PathBuf,
    /// Digest of the file itself.
    #[serde(serialize_with = "as_text")]
    pub file_digest: Digest,
    pub size: u64,
}

fn as_text<S: Serializer>(v: &impl std::fmt::Display, s: S) -> Result<S::Ok, S::Error> {
    s.collect_str(v)
}

impl Client {
    /// Push the file at `path` to `r` (its tag), streamed, recording `name`
    /// as its file name (left out when [`safe_file_name`] refuses it).
    /// Nothing is sent when the registry has it already.
    pub async fn push_file(
        &self,
        r: &Reference,
        path: &Path,
        name: Option<&str>,
    ) -> Result<PushedFile, OciError> {
        let meta = tokio::fs::metadata(path)
            .await
            .map_err(|e| OciError::io(path, e))?;
        if !meta.is_file() {
            return Err(OciError::io(
                path,
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "not a regular file (pack a directory with `tar`)",
                ),
            ));
        }
        let (file_digest, size) = hash_file(path).await.map_err(|e| OciError::io(path, e))?;
        let name = name.filter(|n| safe_file_name(n));
        if name.is_none() {
            tracing::warn!(artifact = %r, "the file's name is hidden or unusual and not recorded: pull it with `--to PATH`");
        }
        let manifest = file_manifest(&file_digest, size, name)?;
        let config = Digest::compute(Algorithm::Sha256, EMPTY_JSON);
        let mut up_to_date = self
            .push_blob(r, &config, Bytes::from_static(EMPTY_JSON))
            .await?
            == PushOutcome::Skipped;
        if self.head_blob(r, &file_digest).await?.is_none() {
            // The registry checks the digest, so a file changed meanwhile is refused.
            if let Err(e) = self.upload_file(r, &file_digest, size, path).await {
                let same = tokio::fs::metadata(path).await.is_ok_and(|now| {
                    now.len() == size && now.modified().ok() == meta.modified().ok()
                });
                return Err(if same {
                    e
                } else {
                    OciError::FileChanged { path: path.into() }
                });
            }
            up_to_date = false;
        }
        let tagged = r.clone().without_digest();
        let current = self.head_manifest(&tagged).await?.and_then(|h| h.digest);
        if current.as_ref() != Some(&manifest.digest) {
            self.push_manifest(&tagged, &manifest).await?;
            up_to_date = false;
        }
        Ok(PushedFile {
            target: tagged,
            digest: manifest.digest,
            file_digest,
            size,
            up_to_date,
        })
    }

    /// Download the file `r` holds to `dest`; into it under the recorded
    /// name when `dest` is a directory. The file appears (atomically, mode
    /// 0600) once its size and digest are verified. An existing file is
    /// only replaced with `force`, a directory never.
    pub async fn pull_file(
        &self,
        r: &Reference,
        dest: &Path,
        force: bool,
    ) -> Result<PulledFile, OciError> {
        let (digest, layer) = self.artifact_layer(r, FILE_LAYER).await?;
        let path = if dest.is_dir() {
            let name = layer.annotations.get(TITLE).map_or("", String::as_str);
            if !safe_file_name(name) {
                return Err(OciError::FileName {
                    what: format!("artifact {r}"),
                    name: name.chars().take(100).collect(),
                });
            }
            dest.join(name)
        } else if dest.as_os_str().as_encoded_bytes().ends_with(b"/") {
            return Err(OciError::io(dest, std::io::ErrorKind::NotADirectory.into()));
        } else {
            dest.to_owned()
        };
        let exists = || OciError::FileExists { path: path.clone() };
        if path.is_dir() || (!force && path.symlink_metadata().is_ok()) {
            return Err(exists());
        }
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        // Created with mode 0600.
        let (tmp, size) = self
            .download_blob(r, &layer.digest, Some(layer.size), dir)
            .await?;
        let placed = if force {
            tmp.persist(&path)
        } else {
            tmp.persist_noclobber(&path)
        };
        placed.map_err(|e| match e.error.kind() {
            std::io::ErrorKind::AlreadyExists => exists(),
            _ => OciError::io(&path, e.error),
        })?;
        tracing::info!(artifact = %r, digest = %layer.digest, dest = %path.display(), "file pulled");
        Ok(PulledFile {
            source: r.clone(),
            path,
            digest,
            file_digest: layer.digest,
            size,
        })
    }
}

/// Whether a file name from a registry can be used in a directory: one
/// visible path component without separators, control characters or
/// characters that change how the rest is displayed.
pub fn safe_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('.')
        && !name
            .chars()
            .any(|c| matches!(c, '/' | '\\') || c.is_control() || is_format(c))
}

/// Unicode's format characters (category Cf: bidirectional controls,
/// zero-width characters, tags, …) and line and paragraph separators.
fn is_format(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}'
        | '\u{890}'..='\u{891}' | '\u{8e2}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
        | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
        | '\u{fff9}'..='\u{fffb}' | '\u{110bd}' | '\u{110cd}' | '\u{13430}'..='\u{1343f}'
        | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e007f}')
}

/// The manifest of a file. The same file and name give the same bytes, so
/// an unchanged file keeps its digest.
fn file_manifest(digest: &Digest, size: u64, name: Option<&str>) -> Result<Manifest, OciError> {
    let config = Digest::compute(Algorithm::Sha256, EMPTY_JSON);
    let title = name
        .filter(|n| safe_file_name(n))
        .map_or_else(String::new, |n| {
            format!(
                r#","annotations":{{"{TITLE}":{}}}"#,
                serde_json::Value::from(n)
            )
        });
    let doc = format!(
        r#"{{"schemaVersion":2,"mediaType":"{OCI_MANIFEST}","artifactType":"{FILE_ARTIFACT}","config":{{"mediaType":"{EMPTY_CONFIG}","digest":"{config}","size":{}}},"layers":[{{"mediaType":"{FILE_LAYER}","digest":"{digest}","size":{size}{title}}}]}}"#,
        EMPTY_JSON.len()
    );
    Manifest::from_bytes(Bytes::from(doc), Some(OCI_MANIFEST))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ManifestKind;

    #[test]
    fn file_names() {
        for ok in [
            "fw.bin",
            "a b",
            "modèle-1.gguf",
            "x..y",
            "-rf",
            "固件.bin",
            "e\u{301}",
        ] {
            assert!(safe_file_name(ok), "{ok}");
        }
        let long = "x".repeat(256);
        for bad in [
            "",
            ".",
            "..",
            ".bashrc",
            "../x",
            "/etc/passwd",
            "a/b",
            "a\\b",
            "a\nb",
            "a\0",
            "a\u{1b}[2J",
            "invoice\u{202e}fdp.sh",
            "a\u{200b}b",
            "a\u{ad}b",
            "a\u{2028}b",
            "a\u{e0041}",
            long.as_str(),
        ] {
            assert!(!safe_file_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn manifest_is_valid_and_stable() {
        let d = Digest::compute(Algorithm::Sha256, b"x");
        let m = file_manifest(&d, 1, Some(r#"a "q".bin"#)).unwrap();
        assert_eq!(m, file_manifest(&d, 1, Some(r#"a "q".bin"#)).unwrap());
        let ManifestKind::Image(i) = m.parse().unwrap() else {
            panic!("not an image manifest");
        };
        assert_eq!(i.artifact_type.as_deref(), Some(FILE_ARTIFACT));
        assert_eq!((i.config.size, i.layers.len()), (2, 1));
        assert_eq!(i.layers[0].annotations[TITLE], r#"a "q".bin"#);
        let m = file_manifest(&d, 1, None).unwrap();
        assert!(!String::from_utf8_lossy(&m.bytes).contains("annotations"));
    }
}

// SPDX-License-Identifier: Apache-2.0
//! Downloading the pinned artifacts on the Day-0 host and turning them
//! into files to place on the nodes.

use std::path::{Path, PathBuf};

use kiti_artifact::{Algorithm, Cache, Digest, Downloader, DownloaderOptions, ExtractOptions};
use kiti_core::Workspace;
use kiti_nodes::Arch;

use crate::KubeadmError;
use crate::release::{Artifact, Install, Release};

/// A verified local file and where it goes on a node.
#[derive(Clone, Debug)]
pub(crate) struct NodeFile {
    pub local: PathBuf,
    pub digest: Digest,
    pub remote: String,
    pub mode: u32,
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> KubeadmError + '_ {
    move |source| KubeadmError::Io {
        path: path.to_owned(),
        source,
    }
}

async fn fetch(
    ws: &Workspace,
    a: &Artifact,
    download: &DownloaderOptions,
) -> Result<(PathBuf, Digest), KubeadmError> {
    let digest: Digest = format!("sha256:{}", a.sha256).parse()?;
    let url = a
        .url
        .parse()
        .map_err(|e: url::ParseError| KubeadmError::Render(format!("{}: {e}", a.url)))?;
    let downloader = Downloader::new(download.clone())?;
    let path = Cache::new(ws.cache_dir())
        .get_or_fetch(&downloader, &url, &digest)
        .await?;
    Ok((path, digest))
}

/// Every file of `release` for `arch`, downloaded (once) and verified.
/// Tarballs are unpacked next to the cache, under the archive digest.
pub(crate) async fn node_files(
    ws: &Workspace,
    release: &Release,
    arch: Arch,
    download: &DownloaderOptions,
) -> Result<Vec<NodeFile>, KubeadmError> {
    let mut out = Vec::new();
    for a in release.artifacts(arch) {
        let (path, digest) = fetch(ws, &a, download).await?;
        match a.install {
            Install::File(remote) => out.push(NodeFile {
                local: path,
                digest,
                remote: remote.to_owned(),
                mode: a.mode,
            }),
            Install::Tar { prefix, dir } => {
                let unpacked = unpack(ws, &path, &digest).await?;
                let src = unpacked.join(prefix);
                let mut entries: Vec<_> = std::fs::read_dir(&src)
                    .map_err(io(&src))?
                    .collect::<Result<_, _>>()
                    .map_err(io(&src))?;
                entries.sort_by_key(std::fs::DirEntry::file_name);
                for e in entries {
                    use std::os::unix::fs::PermissionsExt as _;
                    let meta = e.metadata().map_err(io(&e.path()))?;
                    // Executables only (skips README, LICENSE).
                    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
                        continue;
                    }
                    let local = e.path();
                    let data = tokio::fs::read(&local).await.map_err(io(&local))?;
                    out.push(NodeFile {
                        digest: Digest::compute(Algorithm::Sha256, &data),
                        remote: format!("{dir}/{}", e.file_name().to_string_lossy()),
                        local,
                        mode: a.mode,
                    });
                }
            }
        }
    }
    Ok(out)
}

/// Unpack a verified archive once into `state/kubeadm/unpacked/<hex>`.
async fn unpack(ws: &Workspace, archive: &Path, digest: &Digest) -> Result<PathBuf, KubeadmError> {
    let root = ws.state_dir().join("kubeadm").join("unpacked");
    let dest = root.join(digest.hex());
    if dest.is_dir() {
        return Ok(dest);
    }
    std::fs::create_dir_all(&root).map_err(io(&root))?;
    let tmp = root.join(format!(".{}.tmp", digest.hex()));
    if tmp.exists() {
        std::fs::remove_dir_all(&tmp).map_err(io(&tmp))?;
    }
    kiti_artifact::extract_tar_async(archive.to_owned(), tmp.clone(), ExtractOptions::default())
        .await?;
    std::fs::rename(&tmp, &dest).map_err(io(&dest))?;
    Ok(dest)
}

/// The text of a small pinned download (a manifest).
pub(crate) async fn fetch_text(
    ws: &Workspace,
    url: &str,
    sha256: &'static str,
    download: &DownloaderOptions,
) -> Result<String, KubeadmError> {
    let a = Artifact {
        name: "manifest",
        url: url.to_owned(),
        sha256,
        install: Install::File(""),
        mode: 0o644,
    };
    let (path, _) = fetch(ws, &a, download).await?;
    tokio::fs::read_to_string(&path).await.map_err(io(&path))
}

// SPDX-License-Identifier: Apache-2.0
//! Ironic on the Day-0 host: the API, DHCP/network boot and an HTTP server
//! for deploy ramdisks and OS images, all in containers on the kit's
//! provisioning network. Used by the PXE OS provider (standalone) and by
//! Metal3 (through the bare-metal operator).
//!
//! Layout under `.kiti/ironic/`: `shared/` (served files, logs, the API
//! socket), `auth/htpasswd`, `images/` (conversion records). The API
//! password is generated once into `.kiti/secrets/ironic-password` (0600),
//! the server certificate is the `ironic` bundle of the workspace PKI.
//!
//! Endpoints on the provisioning address:
//! - `https://<addr>:6385` — API (TLS, basic auth) and `/images/<name>`
//!   (TLS, no auth) for OS images;
//! - `http://<addr>:6180` — plain HTTP for iPXE (boot scripts and the
//!   deploy kernel/ramdisk). Stock iPXE firmware cannot verify our CA, so
//!   this hop is unencrypted; the deploy ramdisk then verifies everything
//!   else (API, image) against the kiti CA injected into it.
//! - DHCP and TFTP (dnsmasq) on `interface`.

mod bmc;
mod client;
mod release;
mod services;

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kiti_api::v1alpha1::ProvisioningNetwork;
use kiti_artifact::{Algorithm, Cache, Digest, Downloader, Hasher};
use kiti_container::{
    BindMount, ContainerSpec, ContainerStatus, EnsureOutcome, PullPolicy, Relabel, RestartPolicy,
    Runtime, RuntimePreference,
};
use kiti_core::Workspace;
use kiti_core::fs::{MODE_DIR_PRIVATE, MODE_SECRET, ensure_dir, write_atomic};
use kiti_day0::{RegistryAccess, StartedWith};
use kiti_pki::{LeafOptions, Pki, Usage};
use secrecy::{ExposeSecret, SecretString};
use url::Url;

pub use bmc::{BMC_CA_DIR, DriverConfig, driver_config};
pub use client::{IronicClient, Node};
pub use release::{
    IPA_BUILD, IPA_INITRAMFS_SHA256, IPA_KERNEL_SHA256, IRONIC_IMAGE, IRONIC_VERSION, ipa_files,
};
pub use services::{API_PORT, HTTP_PORT, container_names};

/// User name of the API login.
pub const API_USER: &str = "kiti";

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum IronicError {
    #[error("{}: {source}", path.display())]
    #[diagnostic(code(kiti::ironic::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    #[diagnostic(transparent)]
    Container(#[from] kiti_container::ContainerError),
    #[error(transparent)]
    #[diagnostic(transparent)]
    Pki(#[from] kiti_pki::PkiError),
    #[error(transparent)]
    #[diagnostic(transparent)]
    Artifact(#[from] kiti_artifact::ArtifactError),
    #[error(transparent)]
    #[diagnostic(transparent)]
    Credentials(#[from] kiti_registry::RegistryError),
    #[error(transparent)]
    #[diagnostic(transparent)]
    Day0(#[from] kiti_day0::Day0Error),
    #[error("the workspace has no CA yet")]
    #[diagnostic(code(kiti::ironic::not_initialized), help("run `kiti init` first"))]
    NotInitialized,
    #[error("Ironic API request failed")]
    #[diagnostic(code(kiti::ironic::http))]
    Http(#[source] reqwest::Error),
    #[error("Ironic `{call}` returned {status}: {message}")]
    #[diagnostic(code(kiti::ironic::api))]
    Api {
        call: String,
        status: u16,
        message: String,
    },
    #[error("Ironic at {url} not ready after {waited:?}: {last}")]
    #[diagnostic(
        code(kiti::ironic::not_ready),
        help("see `docker logs` of the kiti-ironic-* containers")
    )]
    NotReady {
        url: String,
        waited: Duration,
        last: String,
    },
    #[error("node `{node}` ended in `{state}`: {error}")]
    #[diagnostic(
        code(kiti::ironic::provision),
        help("the details are in the log of the kiti-ironic-* container (`docker logs`)")
    )]
    Provision {
        node: String,
        state: String,
        error: String,
    },
    #[error("node `{node}` still `{state}` after {waited:?} (waiting for `{want}`)")]
    #[diagnostic(code(kiti::ironic::timeout))]
    Timeout {
        node: String,
        want: String,
        state: String,
        waited: Duration,
    },
    #[error("BMC address `{address}`: {reason}")]
    #[diagnostic(code(kiti::ironic::bmc_address))]
    BmcAddress { address: String, reason: String },
    #[error("cannot publish `{name}`: {reason}")]
    #[diagnostic(code(kiti::ironic::publish))]
    Publish { name: String, reason: String },
    #[error("`{}` does not match {expected}", path.display())]
    #[diagnostic(code(kiti::ironic::checksum))]
    Checksum { path: PathBuf, expected: String },
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> IronicError + '_ {
    move |source| IronicError::Io {
        path: path.to_owned(),
        source,
    }
}

/// How to reach a running Ironic. `Debug` redacts the password.
#[derive(Clone)]
pub struct IronicEndpoint {
    /// Ironic API (`https://<address>:6385`).
    pub api: Url,
    /// PEM CA the API and HTTP server certificates chain to.
    pub ca_pem: Vec<u8>,
    pub username: String,
    pub password: SecretString,
    /// Base URL of the plain-HTTP server iPXE downloads from
    /// (`http://<address>:6180`). Published OS images are served over TLS
    /// on the API port instead (see [`Ironic::publish`]).
    pub http: Url,
    /// Deploy ramdisk (IPA) kernel and initramfs on that server.
    pub deploy_kernel: Url,
    pub deploy_ramdisk: Url,
}

impl std::fmt::Debug for IronicEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IronicEndpoint")
            .field("api", &self.api.as_str())
            .field("ca_pem", &format_args!("<{} bytes>", self.ca_pem.len()))
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("http", &self.http.as_str())
            .field("deploy_kernel", &self.deploy_kernel.as_str())
            .field("deploy_ramdisk", &self.deploy_ramdisk.as_str())
            .finish()
    }
}

/// The Ironic services of one workspace.
#[derive(Debug)]
pub struct Ironic {
    ws: Workspace,
    network: ProvisioningNetwork,
    macs: Vec<String>,
    bmc_cas: Vec<(String, Vec<u8>)>,
}

impl Ironic {
    pub fn new(ws: &Workspace, network: &ProvisioningNetwork) -> Self {
        Self {
            ws: ws.clone(),
            network: network.clone(),
            macs: Vec::new(),
            bmc_cas: Vec::new(),
        }
    }

    /// Answer DHCP only for these MACs (provisioning NICs of the kit's
    /// nodes). Without any, every client on the interface gets a lease.
    #[must_use]
    pub fn with_macs<I, S>(mut self, macs: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.macs = macs
            .into_iter()
            .map(|m| m.into().to_ascii_lowercase())
            .collect();
        self.macs.sort();
        self.macs.dedup();
        self
    }

    /// CA bundles (PEM) of the nodes' BMCs, by node name: written to
    /// `<node>.crt` in [`BMC_CA_DIR`] for [`DriverConfig::set_ca_file`].
    #[must_use]
    pub fn with_bmc_cas(mut self, cas: Vec<(String, Vec<u8>)>) -> Self {
        self.bmc_cas = cas;
        self
    }

    /// Path of `node`'s BMC CA bundle inside the Ironic container.
    pub fn bmc_ca_path(node: &str) -> String {
        format!("{BMC_CA_DIR}/{node}.crt")
    }

    fn dir(&self) -> PathBuf {
        self.ws.state_dir().join("ironic")
    }

    fn shared(&self) -> PathBuf {
        self.dir().join("shared")
    }

    fn images(&self) -> PathBuf {
        self.shared().join("html/images")
    }

    fn password_file(&self) -> PathBuf {
        self.ws.state_dir().join("secrets/ironic-password")
    }

    fn layout(&self, pki: &Pki) -> Result<services::Layout, IronicError> {
        Ok(services::Layout {
            shared_dir: self.shared(),
            tls_dir: pki.bundle_dir("ironic")?,
            auth_dir: self.dir().join("auth"),
            bmc_ca_dir: self.dir().join("bmc-ca"),
        })
    }

    /// The endpoint of the services (whether or not they run).
    pub fn endpoint(&self) -> Result<IronicEndpoint, IronicError> {
        let ca = Pki::for_workspace(&self.ws)
            .load_ca()?
            .ok_or(IronicError::NotInitialized)?;
        let (password, _) =
            kiti_registry::load_or_generate_password(None, self.ws.root(), &self.password_file())?;
        let http: Url = services::http_url(&self.network)
            .parse()
            .expect("valid URL");
        let file = |n: &str| http.join(&format!("images/{n}")).expect("valid URL");
        Ok(IronicEndpoint {
            api: services::api_url(&self.network).parse().expect("valid URL"),
            ca_pem: ca.cert_pem().as_bytes().to_vec(),
            username: API_USER.to_owned(),
            password,
            deploy_kernel: file("ironic-python-agent.kernel"),
            deploy_ramdisk: file("ironic-python-agent.initramfs"),
            http,
        })
    }

    /// Write the API's certificate and login. The services read them, and
    /// the deploy ramdisk, only when they start.
    fn write_login(
        &self,
        pki: &Pki,
        ca: &kiti_pki::Ca,
        layout: &services::Layout,
        endpoint: &IronicEndpoint,
    ) -> Result<StartedWith, IronicError> {
        let htpasswd = layout.auth_dir.join("htpasswd");
        let mut files = vec![layout.tls_dir.join(kiti_pki::TLS_CERT), htpasswd.clone()];
        files.extend(release::ipa_files().map(|(_, _, name)| self.images().join(name)));
        let started = StartedWith::open(&self.dir(), files)?;

        let mut leaf_opts =
            LeafOptions::new("kiti ironic", Usage::ServerAuth).ip(self.network.address);
        leaf_opts.organization = Some("kiti".into());
        pki.ensure_leaf(ca, "ironic", &leaf_opts)?;

        let current = std::fs::read_to_string(&htpasswd).unwrap_or_default();
        if !htpasswd_matches(&current, &endpoint.password) {
            let line = kiti_registry::htpasswd_line(&kiti_registry::Credentials {
                username: API_USER.to_owned(),
                password: endpoint.password.clone(),
            })?;
            write_atomic(&htpasswd, line.as_bytes(), MODE_SECRET).map_err(io(&htpasswd))?;
        }
        Ok(started)
    }

    /// Start (or reconcile) the services. Idempotent: unchanged containers
    /// keep running; a changed configuration, certificate or password
    /// restarts them (Ironic's state then starts empty).
    ///
    /// The image runs in the host's container engine (Docker; host
    /// networking and DHCP need it), by digest; when the engine lacks it, it
    /// is loaded from the Day-0 registry of `access` (see
    /// [`kiti_day0::ensure_host_image`]) before falling back to a pull.
    pub async fn up(&self, access: &RegistryAccess) -> Result<IronicEndpoint, IronicError> {
        let pki = Pki::for_workspace(&self.ws);
        let ca = pki.load_ca()?.ok_or(IronicError::NotInitialized)?;
        let layout = self.layout(&pki)?;
        for d in [
            self.dir(),
            layout.auth_dir.clone(),
            self.dir().join("images"),
            self.ws.state_dir().join("secrets"),
            self.shared(),
            self.shared().join("html"),
            self.images(),
            layout.bmc_ca_dir.clone(),
        ] {
            ensure_dir(&d, MODE_DIR_PRIVATE).map_err(io(&d))?;
        }
        // Read at each request: no restart needed when they change.
        for (node, pem) in &self.bmc_cas {
            let p = layout.bmc_ca_dir.join(format!("{node}.crt"));
            write_atomic(&p, pem, kiti_core::fs::MODE_PUBLIC).map_err(io(&p))?;
        }

        let endpoint = self.endpoint()?;
        let started = self.write_login(&pki, &ca, &layout, &endpoint)?;

        // The deploy ramdisk must be in place before Ironic starts: it
        // picks the files up at start.
        let cache = Cache::new(self.ws.cache_dir());
        let downloader = Downloader::new(access.downloader_options())?;
        for (url, sha, name) in release::ipa_files() {
            let digest: Digest = format!("sha256:{sha}").parse()?;
            let url: Url = url.parse().expect("static URL");
            let cached = cache.get_or_fetch(&downloader, &url, &digest).await?;
            self.place(&cached, name)?;
        }

        let runtime = Runtime::connect(RuntimePreference::Docker).await?;
        kiti_day0::ensure_host_image(&self.ws, runtime.kind(), access, IRONIC_IMAGE).await?;
        runtime
            .ensure_image(IRONIC_IMAGE, PullPolicy::IfNotPresent, None)
            .await?;
        // The services listen on the provisioning address: put it on the
        // interface when it is missing (undone by `down`).
        kiti_day0::ensure_provisioning_address(
            &self.ws,
            &self.network.interface,
            self.network.address,
            self.network.prefix(),
            IRONIC_IMAGE,
        )
        .await?;
        let user = owner(&self.ws.state_dir())?;
        let ws_id = self.ws.id();
        let settings = services::Settings {
            workspace_id: &ws_id,
            network: &self.network,
            macs: &self.macs,
            user: &user,
        };
        let specs = [
            services::ironic_container(&layout, &settings),
            services::httpd_container(&layout, &settings),
            services::dnsmasq_container(&settings),
        ];
        let restart = started.restart_needed()?;
        for spec in &specs {
            let outcome = runtime.ensure_running(spec).await?;
            if restart.is_some()
                && matches!(outcome, EnsureOutcome::Unchanged)
                && spec.name() != specs[2].name()
            {
                runtime.stop(spec.name(), Duration::from_secs(10)).await?;
                runtime.ensure_running(spec).await?;
            }
            tracing::info!(container = spec.name(), ?outcome, "ironic service");
        }
        if let Some(digests) = restart {
            started.save(&digests)?;
        }

        let client = IronicClient::new(&endpoint)?;
        let timeout = Duration::from_mins(3);
        let start = Instant::now();
        loop {
            match client.ready().await {
                Ok(()) => break,
                Err(last) if start.elapsed() > timeout => {
                    return Err(IronicError::NotReady {
                        url: endpoint.api.to_string(),
                        waited: timeout,
                        last,
                    });
                }
                Err(e) => tracing::debug!(error = %e, "ironic not ready"),
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        Ok(endpoint)
    }

    /// Stop and remove the services and their state, and the provisioning
    /// address if `up` added it. Idempotent. The API password stays in
    /// `.kiti/secrets`.
    pub async fn down(&self) -> Result<(), IronicError> {
        let runtime = Runtime::connect(RuntimePreference::Docker).await?;
        for name in container_names(&self.ws.id()) {
            runtime.remove(&name, true).await?;
        }
        kiti_day0::remove_added_address(&self.ws).await?;
        let dir = self.dir();
        match std::fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(&dir)(e)),
            _ => Ok(()),
        }
    }

    /// Serve `local` (verified against `sha256`) as `name` on the HTTP
    /// server; returns its URL. Unchanged files are not copied again.
    ///
    /// The URL is `https://<address>:6385/images/<name>` (TLS with the
    /// kiti CA, which the deploy ramdisk trusts).
    pub async fn publish(
        &self,
        local: &Path,
        sha256: &str,
        name: &str,
    ) -> Result<Url, IronicError> {
        check_name(name)?;
        let hex = sha256.strip_prefix("sha256:").unwrap_or(sha256).to_owned();
        let path = local.to_owned();
        let got = hash_file(&path).await?;
        if got != hex {
            return Err(IronicError::Checksum {
                path,
                expected: format!("sha256:{hex}"),
            });
        }
        ensure_dir(&self.images(), MODE_DIR_PRIVATE).map_err(io(&self.images()))?;
        self.place(local, name)?;
        Ok(self.image_url(name))
    }

    /// Like [`Self::publish`], but a QCOW2 `local` is first converted to a
    /// raw image (with `qemu-img` from the Ironic image, in a throwaway
    /// container), so the deploy ramdisk streams it straight to disk instead
    /// of holding the whole file in memory. Returns the URL and the sha256
    /// (hex) of what is served. A raw `local` is published as is.
    pub async fn publish_raw(
        &self,
        local: &Path,
        sha256: &str,
        name: &str,
    ) -> Result<(Url, String), IronicError> {
        check_name(name)?;
        let hex = sha256.strip_prefix("sha256:").unwrap_or(sha256).to_owned();
        if !is_qcow2(local)? {
            let url = self.publish(local, &hex, name).await?;
            return Ok((url, hex));
        }
        let record = self.dir().join("images").join(format!("{name}.json"));
        let target = self.images().join(name);
        if let Ok(r) = std::fs::read(&record)
            && let Ok(r) = serde_json::from_slice::<serde_json::Value>(&r)
            && r["source"] == hex.as_str()
            && let Some(raw) = r["sha256"].as_str()
            && target.exists()
        {
            return Ok((self.image_url(name), raw.to_owned()));
        }
        let got = hash_file(local).await?;
        if got != hex {
            return Err(IronicError::Checksum {
                path: local.to_owned(),
                expected: format!("sha256:{hex}"),
            });
        }
        for d in [self.images(), self.dir().join("images")] {
            ensure_dir(&d, MODE_DIR_PRIVATE).map_err(io(&d))?;
        }
        let part = format!("{name}.part");
        let runtime = Runtime::connect(RuntimePreference::Docker).await?;
        runtime
            .ensure_image(IRONIC_IMAGE, PullPolicy::IfNotPresent, None)
            .await?;
        let cname = format!("kiti-ironic-convert-{}", self.ws.id());
        let spec = ContainerSpec::new(&cname, IRONIC_IMAGE, self.ws.id())
            .entrypoint(["qemu-img"])
            .cmd([
                "convert",
                "-f",
                "qcow2",
                "-O",
                "raw",
                "/in/image",
                &format!("/out/{part}"),
            ])
            .user(owner(&self.ws.state_dir())?)
            .restart(RestartPolicy::No)
            .bind(BindMount::new(local, "/in/image").relabel(Relabel::Shared))
            .bind(
                BindMount::new(self.images(), "/out")
                    .read_write()
                    .relabel(Relabel::Shared),
            );
        runtime.remove(&cname, true).await?;
        tracing::info!(name, "converting image to raw");
        runtime.ensure_running(&spec).await?;
        let status = loop {
            let s = runtime.inspect_state(&cname).await?;
            if matches!(s.status, ContainerStatus::Exited | ContainerStatus::Dead) {
                break s;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        };
        let logs = runtime.logs_tail(&cname, 20).await.unwrap_or_default();
        runtime.remove(&cname, true).await?;
        let part_path = self.images().join(&part);
        if status.exit_code != Some(0) {
            let _ = std::fs::remove_file(&part_path);
            return Err(IronicError::Publish {
                name: name.to_owned(),
                reason: format!("qemu-img convert failed: {}", logs.trim()),
            });
        }
        std::fs::rename(&part_path, &target).map_err(io(&target))?;
        let raw = hash_file(&target).await?;
        let doc = serde_json::json!({ "source": hex, "sha256": raw });
        write_atomic(&record, doc.to_string().as_bytes(), MODE_SECRET).map_err(io(&record))?;
        Ok((self.image_url(name), raw))
    }

    /// Serve the directory tree `src` at `images/<name>/` (files
    /// hard-linked, or copied), replacing what was served there. Returns
    /// its base URL, `https://<address>:6385/images/<name>/` (TLS with the
    /// kiti CA). Symbolic links in `src` are refused.
    pub fn publish_dir(&self, src: &Path, name: &str) -> Result<Url, IronicError> {
        check_name(name)?;
        ensure_dir(&self.images(), MODE_DIR_PRIVATE).map_err(io(&self.images()))?;
        let dst = self.images().join(name);
        let tmp = self.images().join(format!(".{name}.tmp"));
        remove_tree(&tmp)?;
        link_tree(src, &tmp, name)?;
        remove_tree(&dst)?;
        std::fs::rename(&tmp, &dst).map_err(io(&dst))?;
        Ok(
            format!("{}/images/{name}/", services::api_url(&self.network))
                .parse()
                .expect("valid URL"),
        )
    }

    fn image_url(&self, name: &str) -> Url {
        format!("{}/images/{name}", services::api_url(&self.network))
            .parse()
            .expect("valid URL")
    }

    /// Hard-link (or copy) `src` to `images/<name>`; true when it changed.
    fn place(&self, src: &Path, name: &str) -> Result<bool, IronicError> {
        let dst = self.images().join(name);
        if same_file(src, &dst) {
            return Ok(false);
        }
        let tmp = self.images().join(format!(".{name}.tmp"));
        let _ = std::fs::remove_file(&tmp);
        if std::fs::hard_link(src, &tmp).is_err() {
            std::fs::copy(src, &tmp).map_err(io(&tmp))?;
        }
        std::fs::rename(&tmp, &dst).map_err(io(&dst))?;
        Ok(true)
    }
}

fn check_name(name: &str) -> Result<(), IronicError> {
    let ok = !name.is_empty()
        && name.len() <= 128
        && !name.starts_with(['.', '-'])
        && !name.starts_with("ironic")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(IronicError::Publish {
            name: name.to_owned(),
            reason: "names are [A-Za-z0-9._-], not starting with `.`, `-` or `ironic`".into(),
        })
    }
}

fn remove_tree(p: &Path) -> Result<(), IronicError> {
    match std::fs::remove_dir_all(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(p)(e)),
        _ => Ok(()),
    }
}

/// Recreate `src` under `dst`: directories private, files hard-linked
/// (copied across file systems).
fn link_tree(src: &Path, dst: &Path, name: &str) -> Result<(), IronicError> {
    ensure_dir(dst, MODE_DIR_PRIVATE).map_err(io(dst))?;
    for entry in std::fs::read_dir(src).map_err(io(src))? {
        let entry = entry.map_err(io(src))?;
        let (from, to) = (entry.path(), dst.join(entry.file_name()));
        let kind = entry.file_type().map_err(io(&from))?;
        if kind.is_dir() {
            link_tree(&from, &to, name)?;
        } else if kind.is_file() {
            if std::fs::hard_link(&from, &to).is_err() {
                std::fs::copy(&from, &to).map_err(io(&to))?;
            }
        } else {
            return Err(IronicError::Publish {
                name: name.to_owned(),
                reason: format!("`{}` is not a file or directory", from.display()),
            });
        }
    }
    Ok(())
}

fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
        _ => false,
    }
}

fn is_qcow2(path: &Path) -> Result<bool, IronicError> {
    let mut magic = [0u8; 4];
    let mut f = std::fs::File::open(path).map_err(io(path))?;
    Ok(f.read_exact(&mut magic).is_ok() && magic == *b"QFI\xfb")
}

/// sha256 (hex) of a file, streamed.
async fn hash_file(path: &Path) -> Result<String, IronicError> {
    let p = path.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut f = std::fs::File::open(&p).map_err(io(&p))?;
        let mut h = Hasher::new(Algorithm::Sha256);
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = f.read(&mut buf).map_err(io(&p))?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        Ok(h.finish().hex().to_owned())
    })
    .await
    .expect("hash task")
}

fn htpasswd_matches(line: &str, password: &SecretString) -> bool {
    line.trim()
        .split_once(':')
        .filter(|(u, _)| *u == API_USER)
        .is_some_and(|(_, hash)| bcrypt::verify(password.expose_secret(), hash).unwrap_or(false))
}

fn owner(dir: &Path) -> Result<String, IronicError> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(dir).map_err(io(dir))?;
    Ok(format!("{}:{}", m.uid(), m.gid()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for ok in ["ubuntu-24.04.raw", "img_1.qcow2"] {
            check_name(ok).unwrap();
        }
        for bad in [
            "",
            ".hidden",
            "ironic-python-agent.kernel",
            "a/b",
            "../x",
            "x y",
        ] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn htpasswd_check() {
        let pw = SecretString::from("s3cret");
        let line = kiti_registry::htpasswd_line(&kiti_registry::Credentials {
            username: API_USER.into(),
            password: pw.clone(),
        })
        .unwrap();
        assert!(htpasswd_matches(&line, &pw));
        assert!(!htpasswd_matches(&line, &SecretString::from("other")));
        assert!(!htpasswd_matches("", &pw));
    }

    /// Files as an older kiti left them, then written by runs of this one
    /// that end before the restart.
    #[test]
    fn a_restart_is_needed_for_new_files_only() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::new(d.path());
        let net: ProvisioningNetwork = serde_json::from_value(serde_json::json!({
            "interface": "p", "address": "10.0.0.1",
            "rangeStart": "10.0.0.100", "rangeEnd": "10.0.0.199"
        }))
        .unwrap();
        let ironic = Ironic::new(&ws, &net);
        let pki = Pki::for_workspace(&ws);
        let ca = pki.ensure_ca(&kiti_pki::CaOptions::default()).unwrap();
        let layout = ironic.layout(&pki).unwrap();
        for dir in [
            &ws.state_dir().join("secrets"),
            &layout.auth_dir,
            &ironic.images(),
        ] {
            ensure_dir(dir, MODE_DIR_PRIVATE).unwrap();
        }
        let kernel = ironic.images().join("ironic-python-agent.kernel");
        std::fs::write(&kernel, "v1").unwrap();
        let run = || {
            let endpoint = ironic.endpoint().unwrap();
            ironic.write_login(&pki, &ca, &layout, &endpoint).unwrap()
        };
        let needed = || run().restart_needed().unwrap();
        let forget = || std::fs::remove_file(ironic.dir().join("started-with")).unwrap();
        assert!(needed().is_some(), "new");

        // No record, unchanged files: a restart would empty Ironic.
        forget();
        assert_eq!(needed(), None);
        assert_eq!(needed(), None);

        // No record, a new certificate or ramdisk, interrupted twice.
        for ramdisk in [false, true] {
            forget();
            if ramdisk {
                run();
                std::fs::write(&kernel, "v2").unwrap();
            } else {
                pki.rotate_leaves().unwrap();
            }
            assert!(needed().is_some() && needed().is_some());
            run().save(&needed().unwrap()).unwrap();
            assert_eq!(needed(), None);
        }
    }

    #[tokio::test]
    async fn publish_verifies_and_links() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::new(d.path());
        let net: ProvisioningNetwork = serde_json::from_value(serde_json::json!({
            "interface": "p", "address": "10.0.0.1",
            "rangeStart": "10.0.0.100", "rangeEnd": "10.0.0.199"
        }))
        .unwrap();
        let ironic = Ironic::new(&ws, &net);
        let src = d.path().join("img");
        std::fs::write(&src, b"hello").unwrap();
        let sha = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        assert!(
            ironic
                .publish(&src, &"0".repeat(64), "x.raw")
                .await
                .is_err()
        );
        let url = ironic.publish(&src, sha, "x.raw").await.unwrap();
        assert_eq!(url.as_str(), "https://10.0.0.1:6385/images/x.raw");
        let dst = ironic.images().join("x.raw");
        assert!(same_file(&src, &dst));
        assert!(!ironic.place(&src, "x.raw").unwrap(), "unchanged");
        // A tree replaces the previous one.
        let tree = d.path().join("tree");
        std::fs::create_dir_all(tree.join("dists/noble")).unwrap();
        std::fs::write(tree.join("dists/noble/InRelease"), b"r").unwrap();
        let base = ironic.publish_dir(&tree, "apt-1").unwrap();
        assert_eq!(base.as_str(), "https://10.0.0.1:6385/images/apt-1/");
        let served = ironic.images().join("apt-1/dists/noble/InRelease");
        assert!(same_file(&tree.join("dists/noble/InRelease"), &served));
        std::fs::remove_file(tree.join("dists/noble/InRelease")).unwrap();
        std::fs::write(tree.join("x"), b"x").unwrap();
        ironic.publish_dir(&tree, "apt-1").unwrap();
        assert!(!served.exists());
        assert!(ironic.images().join("apt-1/x").exists());
        assert!(ironic.publish_dir(&tree, "../x").is_err());
        // Raw input is served as is.
        let (url, raw) = ironic.publish_raw(&src, sha, "y.raw").await.unwrap();
        assert!(url.as_str().ends_with("/images/y.raw"));
        assert_eq!(raw, sha);
    }
}

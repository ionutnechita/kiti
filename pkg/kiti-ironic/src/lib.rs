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

/// How long to wait for a running Ironic to answer before giving up on it.
const PATIENCE: Duration = Duration::from_secs(30);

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
    #[error(
        "Ironic has to restart but does not answer, and may still need: {}",
        nodes.join(", ")
    )]
    #[diagnostic(
        code(kiti::ironic::in_use),
        help(
            "a restart makes Ironic forget its nodes: an installation still running breaks, and \
             the next run installs the named nodes again. Look at `docker logs {container}`; if \
             the loss is acceptable, `docker rm -f {container}` and run the command again"
        )
    )]
    InUse {
        container: String,
        nodes: Vec<String>,
    },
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
    /// Whether [`Ironic::up`] left Ironic as it was, since it needs its
    /// nodes: call it again once they are finished.
    pub postponed: bool,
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
            .field("postponed", &self.postponed)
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
    unfinished: Vec<String>,
}

impl Ironic {
    pub fn new(ws: &Workspace, network: &ProvisioningNetwork) -> Self {
        Self {
            ws: ws.clone(),
            network: network.clone(),
            macs: Vec::new(),
            bmc_cas: Vec::new(),
            unfinished: Vec::new(),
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

    /// Nodes whose installation began and was not seen to finish: losing
    /// Ironic's state would install them again, even those it calls
    /// `active`.
    #[must_use]
    pub fn with_unfinished(mut self, nodes: Vec<String>) -> Self {
        self.unfinished = nodes;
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
            postponed: false,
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

    /// The nodes the running Ironic must not forget, each with its state;
    /// `None` when it cannot be asked (it does not answer, or not with a
    /// certificate and login kiti still has).
    async fn needed_nodes(
        &self,
        endpoint: &IronicEndpoint,
        patience: Duration,
    ) -> Result<Option<Vec<String>>, IronicError> {
        let client = IronicClient::new(endpoint)?;
        let answer = tokio::time::timeout(patience, async {
            loop {
                match client.nodes().await {
                    // It may just have started: the proxy answers first.
                    Err(e @ (IronicError::Http(_) | IronicError::Api { status: 500.., .. })) => {
                        tracing::debug!(error = %e, "ironic does not answer");
                    }
                    other => return other,
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        })
        .await;
        let nodes = match answer {
            Ok(Ok(nodes)) => nodes,
            Ok(Err(e)) => {
                tracing::warn!(error = %e, "cannot ask Ironic for its nodes");
                return Ok(None);
            }
            Err(_) => {
                tracing::warn!("Ironic does not answer");
                return Ok(None);
            }
        };
        Ok(Some(
            nodes
                .into_iter()
                .map(|n| (n.name.unwrap_or(n.uuid), n.provision_state))
                .filter(|(name, state)| {
                    // The Bare Metal Operator names them `<namespace>~<host>`.
                    let host = name.rsplit('~').next().unwrap_or(name);
                    client::in_progress(state)
                        || (state == "active" && self.unfinished.iter().any(|u| u == host))
                })
                .map(|(name, state)| format!("{name} ({state})"))
                .collect(),
        ))
    }

    /// Whether the Ironic behind `endpoint` must not be stopped now: it
    /// needs a node, or cannot be asked while there are unfinished ones.
    pub async fn in_use(&self, endpoint: &IronicEndpoint) -> Result<bool, IronicError> {
        let nodes = match self.needed_nodes(endpoint, PATIENCE).await? {
            Some(nodes) => nodes,
            None => self.unfinished.clone(),
        };
        if !nodes.is_empty() {
            tracing::warn!(
                nodes = nodes.join(", "),
                "Ironic keeps running for these nodes"
            );
        }
        Ok(!nodes.is_empty())
    }

    /// Whether [`Self::up`] would give the service a certificate or login
    /// it did not start with. Reads files only.
    pub fn change_pending(&self) -> Result<bool, IronicError> {
        let pki = Pki::for_workspace(&self.ws);
        let layout = self.layout(&pki)?;
        let cert = layout.tls_dir.join(kiti_pki::TLS_CERT);
        if !cert.exists() {
            return Ok(false);
        }
        let dir = self.dir();
        Ok(pki.pending()?.iter().any(|b| b == "ironic")
            || kiti_day0::restart_pending(&dir, &cert)?
            || kiti_day0::restart_pending(&dir, &layout.auth_dir.join("htpasswd"))?)
    }

    /// Whether the Ironic container runs.
    pub async fn running(&self) -> Result<bool, IronicError> {
        let ws_id = self.ws.id();
        let [name, _, _] = container_names(&ws_id);
        let runtime = Runtime::connect(RuntimePreference::Docker).await?;
        let all = runtime.list_managed(&ws_id).await?;
        Ok(all.iter().any(|c| c.name == name && c.state == "running"))
    }

    /// Whether Ironic already serves the deploy `ramdisk` files.
    async fn serves(&self, ramdisk: &[(PathBuf, &str, &str)]) -> Result<bool, IronicError> {
        for (cached, sha, name) in ramdisk {
            let served = self.images().join(name);
            if !same_file(cached, &served)
                && (!served.exists() || hash_file(&served).await? != *sha)
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Refuse to restart an Ironic that could not be asked while it may
    /// still need the unfinished nodes.
    fn refuse_loss(&self) -> Result<(), IronicError> {
        if self.unfinished.is_empty() {
            return Ok(());
        }
        let [container, _, _] = container_names(&self.ws.id());
        Err(IronicError::InUse {
            container,
            nodes: self.unfinished.clone(),
        })
    }

    /// Start (or reconcile) the services. Idempotent: unchanged containers
    /// keep running; a changed configuration, certificate or password
    /// restarts them (Ironic's state then starts empty).
    ///
    /// While the running Ironic works on nodes, or holds one kiti did not
    /// see finish ([`Self::with_unfinished`]), it is left exactly as it is
    /// and the change waits for a later call. When it cannot be asked, a
    /// restart is refused with [`IronicError::InUse`] if there are
    /// unfinished nodes.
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
        let cache = Cache::new(self.ws.cache_dir());
        let downloader = Downloader::new(access.downloader_options())?;
        let mut ramdisk = Vec::new();
        for (url, sha, name) in release::ipa_files() {
            let digest: Digest = format!("sha256:{sha}").parse()?;
            let url: Url = url.parse().expect("static URL");
            let cached = cache.get_or_fetch(&downloader, &url, &digest).await?;
            ramdisk.push((cached, sha, name));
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

        // A running Ironic keeps its nodes in memory only: ask before
        // anything it uses changes.
        let existing = runtime.list_managed(&ws_id).await?;
        let running = existing
            .iter()
            .find(|c| c.name == specs[0].name() && c.state == "running");
        let replaced = running.is_some_and(|c| c.spec_hash != Some(specs[0].spec_hash()));
        let mut needed = Some(Vec::new());
        if running.is_some() {
            // During a rotation it may still serve the previous CA's
            // certificate.
            let current = IronicEndpoint {
                ca_pem: pki.trust_bundle()?.unwrap_or_default().into_bytes(),
                postponed: true,
                ..endpoint.clone()
            };
            needed = self.needed_nodes(&current, PATIENCE).await?;
            if let Some(nodes) = &needed
                && !nodes.is_empty()
            {
                if replaced || self.change_pending()? || !self.serves(&ramdisk).await? {
                    tracing::warn!(
                        nodes = nodes.join(", "),
                        container = specs[0].name(),
                        "Ironic still needs its state for these nodes: it keeps running as it is, \
                     and a new certificate, login, ramdisk or version waits. An `active` one is \
                     finished with `kiti os provision --node <node>`; if they may be installed again, \
                     `docker rm -f <container>`"
                    );
                }
                // It answered, so the proxy runs too. DHCP keeps no state.
                runtime.ensure_running(&specs[2]).await?;
                return Ok(current);
            }
        }

        // It reads these, and the deploy ramdisk, when it starts.
        let started = self.write_login(&pki, &ca, &layout, &endpoint)?;
        if needed.is_none()
            && (replaced || started.restart_needed()?.is_some() || !self.serves(&ramdisk).await?)
        {
            self.refuse_loss()?;
        }
        for (cached, _, name) in &ramdisk {
            self.place(cached, name)?;
        }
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

    /// An Ironic answering the list of nodes with `response`.
    async fn fake(
        response: wiremock::ResponseTemplate,
    ) -> (wiremock::MockServer, tempfile::TempDir, IronicEndpoint) {
        use wiremock::matchers::{basic_auth, method, path};
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(method("GET"))
            .and(path("/v1/nodes"))
            .and(basic_auth(API_USER, "pw"))
            .respond_with(response)
            .mount(&server)
            .await;
        let d = tempfile::tempdir().unwrap();
        let ca = Pki::open(d.path())
            .ensure_ca(&kiti_pki::CaOptions::default())
            .unwrap();
        let url: Url = server.uri().parse().unwrap();
        let endpoint = IronicEndpoint {
            api: url.clone(),
            ca_pem: ca.cert_pem().as_bytes().to_vec(),
            username: API_USER.into(),
            password: SecretString::from("pw"),
            http: url.clone(),
            deploy_kernel: url.clone(),
            deploy_ramdisk: url,
            postponed: false,
        };
        (server, d, endpoint)
    }

    fn unfinished(ws: &Path, nodes: &[&str]) -> Ironic {
        let net: ProvisioningNetwork = serde_json::from_value(serde_json::json!({
            "interface": "p", "address": "10.0.0.1",
            "rangeStart": "10.0.0.100", "rangeEnd": "10.0.0.199"
        }))
        .unwrap();
        Ironic::new(&Workspace::new(ws), &net)
            .with_unfinished(nodes.iter().map(|n| (*n).to_owned()).collect())
    }

    #[tokio::test]
    async fn nodes_ironic_must_not_forget() {
        let nodes: Vec<_> = [
            ("deploying", "deploying"),
            ("waiting", "wait call-back"),
            ("cleaning", "clean wait"),
            ("inspecting", "inspecting"),
            ("removing", "deleting"),
            ("future", "some new state"),
            ("finished", "active"),
            ("no-ssh", "active"),
            ("ns~no-ssh", "active"),
            ("failed", "deploy failed"),
            ("idle", "available"),
            ("new", "enroll"),
        ]
        .iter()
        .map(|(n, s)| serde_json::json!({"uuid": "u", "name": n, "provision_state": s}))
        .collect();
        let body = serde_json::json!({ "nodes": nodes });
        let (_s, d, e) = fake(wiremock::ResponseTemplate::new(200).set_body_json(body)).await;
        let ironic = unfinished(d.path(), &["no-ssh", "failed", "gone"]);
        let needed = ironic.needed_nodes(&e, Duration::from_secs(9)).await;
        assert_eq!(
            needed.unwrap().unwrap(),
            [
                "deploying (deploying)",
                "waiting (wait call-back)",
                "cleaning (clean wait)",
                "inspecting (inspecting)",
                "removing (deleting)",
                "future (some new state)",
                "no-ssh (active)",
                "ns~no-ssh (active)",
            ]
        );
    }

    #[tokio::test]
    async fn ironic_is_not_stopped_while_another_node_needs_it() {
        let state = |s: &str| {
            wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "nodes": [{"uuid": "u", "name": "b", "provision_state": s}]
            }))
        };
        // `a` was deprovisioned; `b` has no marker yet.
        let (_s, d, e) = fake(state("deploying")).await;
        assert!(unfinished(d.path(), &["b"]).in_use(&e).await.unwrap());
        let (_s, d, e) = fake(state("active")).await;
        assert!(unfinished(d.path(), &["b"]).in_use(&e).await.unwrap());
        // Not of the kit any more, or a failed attempt.
        assert!(!unfinished(d.path(), &[]).in_use(&e).await.unwrap());
        let (_s, d, e) = fake(state("deploy failed")).await;
        assert!(!unfinished(d.path(), &["b"]).in_use(&e).await.unwrap());
        // It cannot be asked.
        let (_s, d, e) = fake(wiremock::ResponseTemplate::new(401)).await;
        assert!(unfinished(d.path(), &["b"]).in_use(&e).await.unwrap());
        assert!(!unfinished(d.path(), &[]).in_use(&e).await.unwrap());
    }

    #[test]
    fn a_change_is_pending_until_ironic_started_with_it() {
        let d = tempfile::tempdir().unwrap();
        let ironic = unfinished(d.path(), &[]);
        let pki = Pki::for_workspace(&ironic.ws);
        let layout = ironic.layout(&pki).unwrap();
        for dir in [&ironic.ws.state_dir().join("secrets"), &layout.auth_dir] {
            ensure_dir(dir, MODE_DIR_PRIVATE).unwrap();
        }
        let ca = pki.ensure_ca(&kiti_pki::CaOptions::default()).unwrap();
        assert!(!ironic.change_pending().unwrap(), "never set up");
        let write = |ca: &kiti_pki::Ca| {
            let endpoint = ironic.endpoint().unwrap();
            ironic.write_login(&pki, ca, &layout, &endpoint).unwrap()
        };
        let restarted = |s: &StartedWith| s.save(&s.restart_needed().unwrap().unwrap()).unwrap();
        restarted(&write(&ca));
        assert!(!ironic.change_pending().unwrap());

        // `up` was postponed: nothing written, the rotation knows.
        let ca = pki.rotate_ca(&kiti_pki::CaOptions::default()).unwrap();
        assert!(ironic.change_pending().unwrap());
        // Written, then interrupted; then restarted.
        let started = write(&ca);
        assert!(ironic.change_pending().unwrap());
        restarted(&started);
        assert!(!ironic.change_pending().unwrap());
        assert!(pki.finish_rotation(false).unwrap());

        // A new login.
        std::fs::write(layout.auth_dir.join("htpasswd"), "x").unwrap();
        assert!(ironic.change_pending().unwrap());
    }

    #[tokio::test]
    async fn a_new_ramdisk_is_seen_before_it_is_placed() {
        let d = tempfile::tempdir().unwrap();
        let ironic = unfinished(d.path(), &[]);
        ensure_dir(&ironic.images(), MODE_DIR_PRIVATE).unwrap();
        let cached = d.path().join("cached");
        std::fs::write(&cached, "hello").unwrap();
        let sha = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        let files = [(cached, sha, "k")];
        assert!(!ironic.serves(&files).await.unwrap());
        // The same content, or the same file.
        std::fs::write(ironic.images().join("k"), "hello").unwrap();
        assert!(ironic.serves(&files).await.unwrap());
        std::fs::write(ironic.images().join("k"), "older").unwrap();
        assert!(!ironic.serves(&files).await.unwrap());
        ironic.place(&files[0].0, "k").unwrap();
        assert!(ironic.serves(&files).await.unwrap());
    }

    #[tokio::test]
    async fn an_ironic_still_starting_is_asked_again() {
        use wiremock::{Mock, ResponseTemplate, matchers::method};
        let body = serde_json::json!({"nodes": [
            {"uuid": "u", "name": "b", "provision_state": "deploying"}
        ]});
        let (server, d, e) = fake(ResponseTemplate::new(200).set_body_json(body)).await;
        // The proxy runs, the API behind it not yet.
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&server)
            .await;
        let needed = unfinished(d.path(), &[])
            .needed_nodes(&e, Duration::from_secs(20))
            .await;
        assert_eq!(needed.unwrap().unwrap(), ["b (deploying)"]);
    }

    #[tokio::test]
    async fn an_ironic_that_cannot_be_asked_may_need_the_unfinished_nodes() {
        let second = Duration::from_secs(1);
        // Another login, an answer that is no list, nothing listening.
        let (_s, d, mut e) = fake(wiremock::ResponseTemplate::new(401)).await;
        let ironic = unfinished(d.path(), &["bm-1"]);
        assert!(ironic.needed_nodes(&e, second).await.unwrap().is_none());
        let ok = wiremock::ResponseTemplate::new(200).set_body_string("{}");
        let (_s2, _d2, e2) = fake(ok).await;
        assert!(ironic.needed_nodes(&e2, second).await.unwrap().is_none());
        e.api = "http://127.0.0.1:1".parse().unwrap();
        assert!(ironic.needed_nodes(&e, second).await.unwrap().is_none());

        let err = ironic.refuse_loss().unwrap_err();
        assert!(err.to_string().contains("bm-1"), "{err}");
        // Nothing unfinished: an expired certificate is simply replaced.
        assert!(unfinished(d.path(), &[]).refuse_loss().is_ok());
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

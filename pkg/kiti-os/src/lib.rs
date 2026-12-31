// SPDX-License-Identifier: Apache-2.0
//! OS provisioning of bare-metal nodes (`spec.os`).
//!
//! Provider `pxe`: Ironic (standalone, on the Day-0 host) network-boots each
//! node and writes `spec.os.image` (or its `nodeImages` entry) to its disk,
//! with a config
//! drive that creates the node's SSH user (key derived from `ssh.key`),
//! installs a host key kiti generated and gives the node its static
//! `address`. The host key is kept in `.kiti/os/<node>/` and is the only
//! key SSH accepts for the node afterwards. A provisioned node is left
//! alone; `deprovision` undeploys it (no disk cleaning) and stops Ironic
//! when no provisioned node is left.
//!
//! A node with a `bmc` is powered and network-booted through it. A node
//! without one is enrolled with Ironic's `manual-management` hardware type:
//! kiti asks a person (through [`OsOptions::operator`]) to power it on
//! with network boot, again from its disk once the image is written, and
//! off after an undeploy.
//!
//! With `spec.os.packageMirror`, `spec.os.packages` and their dependencies
//! are served from the Day-0 host as a partial Ubuntu archive ([`apt`])
//! that keeps the distribution's signatures; [`fetch`] fills the cache
//! beforehand (`kiti os provision --download-only`).

pub mod apt;
mod config;
mod keys;
mod mirror;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::future::join_all;
use kiti_api::v1alpha1::{Node, Os, Pxe};
use kiti_artifact::{Cache, Digest, Downloader};
use kiti_config::LoadedKit;
use kiti_core::Workspace;
use kiti_core::fs::{MODE_DIR_PRIVATE, MODE_SECRET, ensure_dir, write_atomic};
use kiti_ironic::{DriverConfig, Ironic, IronicClient, IronicEndpoint};
use kiti_nodes::{Remote, UnknownHosts};
use serde::Serialize;

pub use config::{
    Customisation, HostKey, RESERVED_USER_DATA, config_drive, custom_user_data, grub_dropin,
    has_kernel_args, instance_info, ironic_node, network_data, user_data, valid_user,
};

/// How long a deploy may take (boot, image write, reboot).
const DEPLOY_TIMEOUT: Duration = Duration::from_mins(40);
/// How long a deployed node may take to answer SSH.
const SSH_TIMEOUT: Duration = Duration::from_mins(15);
/// How long kiti waits for a person to power a machine without a BMC.
const MANUAL_TIMEOUT: Duration = Duration::from_hours(2);

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum OsError {
    #[error("the kit has no `spec.os`")]
    #[diagnostic(code(kiti::os::none), help("add `spec.os` with `provider: pxe`"))]
    NoOs,
    #[error("node `{0}` is not in `spec.nodes`")]
    #[diagnostic(code(kiti::os::unknown_node))]
    UnknownNode(String),
    #[error("node `{node}`: {reason}")]
    #[diagnostic(
        code(kiti::os::unsupported_node),
        help("PXE provisioning needs `mac` and `ssh` with `user` and `key`")
    )]
    Unsupported { node: String, reason: String },
    #[error("node `{0}` was provisioned but does not answer SSH with its pinned host key")]
    #[diagnostic(
        code(kiti::os::unreachable),
        help("check the machine; `kiti os deprovision --node {0}` then `provision` reinstalls it")
    )]
    Unreachable(String),
    #[error("node `{node}`: SSH not ready after {waited:?}: {last}")]
    #[diagnostic(code(kiti::os::ssh_timeout))]
    SshTimeout {
        node: String,
        waited: Duration,
        last: String,
    },
    #[error("{}: {source}", path.display())]
    #[diagnostic(code(kiti::os::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("node `{node}`: SSH key")]
    #[diagnostic(code(kiti::os::key))]
    Key { node: String, reason: String },
    #[error("node `{node}`: cannot set the kernel arguments: {reason}")]
    #[diagnostic(
        code(kiti::os::kernel_args),
        help(
            "use an image with GRUB (grubby or update-grub), or bake the arguments into the image"
        )
    )]
    KernelArgs { node: String, reason: String },
    #[error("node `{node}`: Ironic cannot manage it through its BMC: {error}")]
    #[diagnostic(
        code(kiti::os::bmc),
        help(
            "check `bmc.address`, `bmc.protocol`, the credentials and, for HTTPS, `bmc.caFile` (the CA that signed the BMC certificate)"
        )
    )]
    Bmc { node: String, error: String },
    #[error("node `{0}`: Ironic installed, or is installing, another image than the kit's")]
    #[diagnostic(
        code(kiti::os::other_image),
        help(
            "`kiti os deprovision --node {0}` then `provision` installs the kit's image; to keep what is there, set the kit's image back"
        )
    )]
    OtherImage(String),
    #[error(transparent)]
    #[diagnostic(transparent)]
    Nodes(#[from] kiti_nodes::NodesError),
    #[error("package mirror: {reason}")]
    #[diagnostic(
        code(kiti::os::package_mirror),
        help(
            "check `spec.os.packages` and `spec.os.packageMirror.snapshot`; a first build needs the archive (`snapshot.ubuntu.com`) reachable from the Day-0 host"
        )
    )]
    PackageMirror { reason: String },
    #[error(transparent)]
    #[diagnostic(transparent)]
    Ironic(#[from] kiti_ironic::IronicError),
    #[error(transparent)]
    #[diagnostic(transparent)]
    Container(#[from] kiti_container::ContainerError),
    #[error(transparent)]
    #[diagnostic(transparent)]
    Day0(#[from] kiti_day0::Day0Error),
    #[error(transparent)]
    #[diagnostic(transparent)]
    Artifact(#[from] kiti_artifact::ArtifactError),
    #[error(transparent)]
    #[diagnostic(transparent)]
    Secret(#[from] kiti_core::SecretError),
    #[error(transparent)]
    #[diagnostic(transparent)]
    Inventory(#[from] kiti_nodes::InventoryError),
}

pub(crate) fn io(path: &Path) -> impl FnOnce(std::io::Error) -> OsError + '_ {
    move |source| OsError::Io {
        path: path.to_owned(),
        source,
    }
}

/// What happened to one node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum OsAction {
    /// OS written and the node answers SSH.
    Provisioned,
    /// Already provisioned and reachable; not touched.
    Unchanged,
    /// Undeployed and removed from Ironic.
    Deprovisioned,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OsNodeReport {
    pub name: String,
    pub action: OsAction,
}

/// What `kiti os provision` / `deprovision` did.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OsReport {
    pub kit: String,
    pub provider: String,
    pub nodes: Vec<OsNodeReport>,
    /// What the run left the Ironic services as.
    pub ironic: IronicState,
}

/// The Ironic services after a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum IronicState {
    /// Started or kept: some node is (being) provisioned.
    Running,
    /// Stopped: no provisioned node is left.
    Stopped,
    /// Not needed by this run, so neither started nor stopped.
    Untouched,
}

impl OsReport {
    /// One line per node, for humans.
    pub fn summary(&self) -> String {
        use std::fmt::Write as _;
        let mut s = format!("os `{}` ({})\n", self.kit, self.provider);
        for n in &self.nodes {
            let _ = writeln!(s, "  {:<20} {:?}", n.name, n.action);
        }
        let state = match self.ironic {
            IronicState::Running => "running",
            IronicState::Stopped => "stopped",
            IronicState::Untouched => "untouched",
        };
        let _ = writeln!(s, "  ironic: {state}");
        s
    }
}

/// Something only a person can do, for a node without a BMC.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ManualStep {
    /// Power the machine on with network boot (PXE): Ironic waits for its
    /// deploy ramdisk.
    PowerOnNetworkBoot,
    /// The image is written and the machine powered itself off: power it
    /// on again, booting from its disk.
    PowerOnFromDisk,
    /// Undeployed: power the machine off (its disk still holds the OS).
    PowerOff,
}

/// A [`ManualStep`] for one node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualRequest {
    pub node: String,
    pub step: ManualStep,
}

impl ManualRequest {
    /// The request in one sentence, for a person.
    pub fn message(&self) -> String {
        let n = &self.node;
        match self.step {
            ManualStep::PowerOnNetworkBoot => {
                format!("power on `{n}` and boot it from the network (PXE); kiti is waiting for it")
            }
            ManualStep::PowerOnFromDisk => format!(
                "the OS is written to `{n}` and the machine powered off: power it on again, from its disk (unless it is already running)"
            ),
            ManualStep::PowerOff => {
                format!("`{n}` is undeployed: power the machine off")
            }
        }
    }
}

/// Receives the [`ManualRequest`]s of a run (the CLI shows them).
pub type Operator = Arc<dyn Fn(&ManualRequest) + Send + Sync>;

/// Options of [`provision_with`] and [`deprovision_with`].
#[derive(Clone, Default)]
pub struct OsOptions {
    /// Told what to do by hand for nodes without a BMC; without one the
    /// requests are logged (warning).
    pub operator: Option<Operator>,
}

impl std::fmt::Debug for OsOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OsOptions")
            .field("operator", &self.operator.is_some())
            .finish()
    }
}

impl OsOptions {
    fn ask(&self, node: &str, step: ManualStep) {
        let r = ManualRequest {
            node: node.to_owned(),
            step,
        };
        if let Some(op) = &self.operator {
            op(&r);
        } else {
            tracing::warn!(node, "{}", r.message());
        }
    }
}

/// Per-node state directory (`.kiti/os/<node>`).
fn node_dir(ws: &Workspace, node: &str) -> PathBuf {
    ws.state_dir().join("os").join(node)
}

fn marker(ws: &Workspace, node: &str) -> PathBuf {
    node_dir(ws, node).join("provisioned.json")
}

/// Kit nodes a provisioning run began and did not finish: they have a
/// directory (with their host key) and no marker.
fn unfinished(loaded: &LoadedKit) -> Vec<String> {
    let ws = Workspace::new(&loaded.base_dir);
    loaded
        .kit
        .spec
        .nodes
        .iter()
        .map(|n| n.name.clone())
        .filter(|n| node_dir(&ws, n).is_dir() && !marker(&ws, n).exists())
        .collect()
}

/// A kit node `kiti os provision` installed (its marker in `.kiti/os/<node>/`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvisionedNode {
    pub name: String,
    /// The image source written to its disk.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ironic_uuid: Option<String>,
}

/// The kit's nodes that are provisioned, in kit order (read-only).
pub fn provisioned(loaded: &LoadedKit) -> Vec<ProvisionedNode> {
    let ws = Workspace::new(&loaded.base_dir);
    loaded
        .kit
        .spec
        .nodes
        .iter()
        .filter_map(|n| {
            let text = std::fs::read_to_string(marker(&ws, &n.name)).ok()?;
            let doc: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
            let field = |k: &str| doc[k].as_str().map(str::to_owned);
            Some(ProvisionedNode {
                name: n.name.clone(),
                image: field("image"),
                ironic_uuid: field("ironicUuid"),
            })
        })
        .collect()
}

fn pxe(loaded: &LoadedKit) -> Result<&Pxe, OsError> {
    match &loaded.kit.spec.os {
        Some(Os::Pxe(p)) => Ok(p),
        None => Err(OsError::NoOs),
    }
}

/// The selected nodes (all when `names` is empty), each checked usable.
fn select<'a>(loaded: &'a LoadedKit, names: &[String]) -> Result<Vec<&'a Node>, OsError> {
    let all = &loaded.kit.spec.nodes;
    let picked: Vec<&Node> = if names.is_empty() {
        all.iter().collect()
    } else {
        names
            .iter()
            .map(|n| {
                all.iter()
                    .find(|x| &x.name == n)
                    .ok_or_else(|| OsError::UnknownNode(n.clone()))
            })
            .collect::<Result<_, _>>()?
    };
    for n in &picked {
        let unsupported = |reason: &str| OsError::Unsupported {
            node: n.name.clone(),
            reason: reason.into(),
        };
        if n.mac.is_none() {
            return Err(unsupported("no `mac` of the provisioning NIC"));
        }
        match &n.ssh {
            Some(s) if s.key.is_some() && valid_user(&s.user) => {}
            _ => {
                return Err(unsupported(
                    "needs `ssh.user` (lower-case login) and `ssh.key`",
                ));
            }
        }
    }
    Ok(picked)
}

fn cpu_arch() -> &'static str {
    std::env::consts::ARCH
}

/// Install `spec.os.image` on the selected nodes (all when `names` is
/// empty) and wait until they answer SSH with their pinned host key.
/// Requests for nodes without a BMC are logged: see [`provision_with`].
pub async fn provision(loaded: &LoadedKit, names: &[String]) -> Result<OsReport, OsError> {
    Box::pin(provision_with(loaded, names, &OsOptions::default())).await
}

/// [`provision`], telling `opts.operator` what to do by hand for nodes
/// without a BMC.
pub async fn provision_with(
    loaded: &LoadedKit,
    names: &[String],
    opts: &OsOptions,
) -> Result<OsReport, OsError> {
    let pxe = pxe(loaded)?;
    let nodes = select(loaded, names)?;
    let ws = Workspace::new(&loaded.base_dir);

    let mut reports = Vec::new();
    let mut todo = Vec::new();
    for n in nodes {
        if marker(&ws, &n.name).exists() {
            ssh_ready(loaded, n, Duration::from_secs(30))
                .await
                .map_err(|_| OsError::Unreachable(n.name.clone()))?;
            reports.push(OsNodeReport {
                name: n.name.clone(),
                action: OsAction::Unchanged,
            });
        } else {
            todo.push(n);
        }
    }
    if todo.is_empty() {
        let applied = apply_pending(loaded, pxe, &ws, false).await;
        return Ok(OsReport {
            kit: loaded.kit.metadata.name.clone(),
            provider: "pxe".into(),
            nodes: reports,
            ironic: if applied {
                IronicState::Running
            } else {
                IronicState::Untouched
            },
        });
    }

    let ironic = ironic_for(loaded, pxe, &ws)?;
    let access = kiti_day0::registry_access(loaded)?;
    let built = match &pxe.package_mirror {
        Some(m) if !pxe.packages.is_empty() => {
            Some(mirror::build(&ws, &access, m, &pxe.packages).await?)
        }
        _ => None,
    };
    let endpoint = ironic.up(&access).await?;
    let client = IronicClient::new(&endpoint)?;
    let apt_source = match &built {
        Some(b) => {
            let url = ironic.publish_dir(&b.tree, &b.name)?;
            Some(apt::AptSource {
                host: url.host_str().unwrap_or_default().to_owned(),
                url: url.to_string(),
                ca_pem: String::from_utf8_lossy(&endpoint.ca_pem).into_owned(),
            })
        }
        None => None,
    };

    // The images: verified into the cache, served raw over TLS.
    let downloader = Downloader::new(access.downloader_options())?;
    let cache = Cache::new(ws.cache_dir());
    let mut images: Vec<(String, Image)> = Vec::new();
    for n in &todo {
        let wanted = pxe.image_for(&n.name);
        if images.iter().any(|(c, _)| *c == wanted.checksum) {
            continue;
        }
        let digest: Digest = wanted.checksum.parse()?;
        let cached = cache
            .get_or_fetch(&downloader, &wanted.url, &digest)
            .await?;
        let name = format!("os-{}.raw", &digest.hex()[..16]);
        let (url, raw_sha) = ironic.publish_raw(&cached, digest.hex(), &name).await?;
        images.push((
            wanted.checksum.clone(),
            Image {
                url: url.to_string(),
                sha256: raw_sha,
                source: digest.to_string(),
            },
        ));
    }
    let image_of = |n: &Node| {
        let c = &pxe.image_for(&n.name).checksum;
        &images.iter().find(|(x, _)| x == c).expect("published").1
    };

    let done = finish_all(todo.iter().map(|n| {
        let target = Target {
            image: image_of(n),
            apt: apt_source.as_ref(),
        };
        let run = provision_node(loaded, pxe, &ws, &client, target, n, opts);
        (n.name.as_str(), run)
    }))
    .await?;
    reports.extend(done);
    if endpoint.postponed {
        apply_pending(loaded, pxe, &ws, true).await;
    }
    reports.sort_by_key(|r| loaded.kit.spec.nodes.iter().position(|n| n.name == r.name));
    Ok(OsReport {
        kit: loaded.kit.metadata.name.clone(),
        provider: "pxe".into(),
        nodes: reports,
        ironic: IronicState::Running,
    })
}

/// What [`fetch`] downloaded and mirrored.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OsFetchReport {
    pub kit: String,
    /// OS images in the cache (sources, as digests).
    pub os_images: Vec<String>,
    /// Container images the provider runs, in the Day-0 registry.
    pub images: Vec<kiti_day0::MirroredImage>,
    /// `.deb`s of the package mirror, when the kit has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packages: Option<usize>,
}

impl OsFetchReport {
    /// For humans.
    pub fn summary(&self) -> String {
        use std::fmt::Write as _;
        let mut s = format!("os `{}`: downloaded\n", self.kit);
        for i in &self.os_images {
            let _ = writeln!(s, "  os image {i}");
        }
        for i in &self.images {
            let _ = writeln!(s, "  image    {}", i.target);
        }
        if let Some(n) = self.packages {
            let _ = writeln!(s, "  package mirror: {n} packages");
        }
        s
    }
}

/// Download only (`kiti os provision --download-only`): cache the OS
/// images and the deploy ramdisk, mirror the Ironic and resolver images
/// into the Day-0 registry and build the package mirror, touching no
/// node and starting no service, so that a later [`provision`] works with
/// the Day-0 host offline.
pub async fn fetch(loaded: &LoadedKit) -> Result<OsFetchReport, OsError> {
    let pxe = pxe(loaded)?;
    let ws = Workspace::new(&loaded.base_dir);
    let access = kiti_day0::registry_access(loaded)?;
    let downloader = Downloader::new(access.downloader_options())?;
    let cache = Cache::new(ws.cache_dir());
    let mut os_images = Vec::new();
    for img in std::iter::once(&pxe.image).chain(pxe.node_images.values()) {
        let digest: Digest = img.checksum.parse()?;
        if !os_images.contains(&digest.to_string()) {
            cache.get_or_fetch(&downloader, &img.url, &digest).await?;
            os_images.push(digest.to_string());
        }
    }
    for (url, sha, _) in kiti_ironic::ipa_files() {
        let digest: Digest = format!("sha256:{sha}").parse()?;
        let url = url
            .parse()
            .map_err(|e: url::ParseError| OsError::PackageMirror {
                reason: e.to_string(),
            })?;
        cache.get_or_fetch(&downloader, &url, &digest).await?;
    }
    let mut wanted = std::collections::BTreeSet::from([kiti_ironic::IRONIC_IMAGE.to_owned()]);
    let packages = match &pxe.package_mirror {
        Some(m) if !pxe.packages.is_empty() => {
            wanted.insert(apt::RESOLVER_IMAGE.to_owned());
            Some(mirror::build(&ws, &access, m, &pxe.packages).await?.debs)
        }
        _ => None,
    };
    let client = kiti_day0::oci_client(&access)?;
    let images = kiti_day0::mirror_images(&client, &access, &wanted).await?;
    Ok(OsFetchReport {
        kit: loaded.kit.metadata.name.clone(),
        os_images,
        images,
        packages,
    })
}

/// Restart Ironic for a change that could not be made while it needed its
/// nodes: with `postponed` one a run just left, else one that is pending in
/// a running Ironic. Returns whether Ironic was brought up to date. The
/// nodes are fine either way, so a failure is only reported; the next run
/// tries again.
async fn apply_pending(loaded: &LoadedKit, pxe: &Pxe, ws: &Workspace, postponed: bool) -> bool {
    let applied = Box::pin(async {
        let ironic = ironic_for(loaded, pxe, ws)?;
        let wanted = postponed || (ironic.change_pending()? && ironic.running().await?);
        if !wanted {
            return Ok::<_, OsError>(false);
        }
        let endpoint = ironic.up(&kiti_day0::registry_access(loaded)?).await?;
        Ok(!endpoint.postponed)
    })
    .await;
    applied.unwrap_or_else(|error| {
        tracing::warn!(%error, "Ironic was not restarted for a pending change");
        false
    })
}

fn ironic_for(loaded: &LoadedKit, pxe: &Pxe, ws: &Workspace) -> Result<Ironic, OsError> {
    let mut cas = Vec::new();
    for n in &loaded.kit.spec.nodes {
        if let Some(f) = n.bmc.as_ref().and_then(|b| b.ca_file.as_ref()) {
            let p = loaded.base_dir.join(f);
            cas.push((n.name.clone(), std::fs::read(&p).map_err(io(&p))?));
        }
    }
    Ok(Ironic::new(ws, &pxe.network)
        .with_macs(loaded.kit.spec.nodes.iter().filter_map(|n| n.mac.clone()))
        .with_bmc_cas(cas)
        .with_unfinished(unfinished(loaded)))
}

/// Proxy URLs for cloud-init's package manager, from `spec.host.proxy`.
/// A proxy with a login is not written into the config drive (Ironic
/// keeps it): packages then need a repository reachable without it.
fn package_proxy(loaded: &LoadedKit) -> Option<(Option<String>, Option<String>)> {
    // Proxy call site (kit model; the login stays out of the config drive).
    let p = loaded.kit.spec.host.proxy.as_ref()?;
    if p.username.is_some() {
        tracing::warn!("spec.host.proxy has a login: not passed to cloud-init packages");
        return None;
    }
    Some((
        p.http.as_ref().map(ToString::to_string),
        p.https.as_ref().map(ToString::to_string),
    ))
}

struct Image {
    url: String,
    sha256: String,
    source: String,
}

/// What a node is installed from.
#[derive(Clone, Copy)]
struct Target<'a> {
    image: &'a Image,
    /// The Day-0 package mirror, when the kit has one.
    apt: Option<&'a apt::AptSource>,
}

async fn provision_node(
    loaded: &LoadedKit,
    pxe: &Pxe,
    ws: &Workspace,
    c: &IronicClient,
    target: Target<'_>,
    n: &Node,
    opts: &OsOptions,
) -> Result<OsNodeReport, OsError> {
    let image = target.image;
    let ssh = n.ssh.as_ref().expect("selected");
    let dir = node_dir(ws, &n.name);
    ensure_dir(&ws.state_dir().join("os"), MODE_DIR_PRIVATE).map_err(io(&dir))?;
    ensure_dir(&dir, MODE_DIR_PRIVATE).map_err(io(&dir))?;
    let host_key = keys::host_key(&dir, &n.name)?;
    let key = ssh
        .key
        .as_ref()
        .expect("selected")
        .resolve(&loaded.base_dir)?;
    let authorized = keys::public_of(&key).map_err(|reason| OsError::Key {
        node: n.name.clone(),
        reason,
    })?;

    let login = Login {
        authorized: &authorized,
        host_key: &host_key,
    };
    let node = deploy(loaded, pxe, c, target, n, &login, opts).await?;
    let wait = if n.bmc.is_none() {
        MANUAL_TIMEOUT
    } else {
        SSH_TIMEOUT
    };
    let remote = ssh_ready(loaded, n, wait).await?;
    kernel_args(loaded, &remote, n, &pxe.kernel_args).await?;
    let doc = serde_json::json!({ "image": image.source, "ironicUuid": node.uuid });
    let m = marker(ws, &n.name);
    write_atomic(&m, doc.to_string().as_bytes(), MODE_SECRET).map_err(io(&m))?;
    Ok(OsNodeReport {
        name: n.name.clone(),
        action: OsAction::Provisioned,
    })
}

/// Run every node to its end, though others fail; then the first error.
/// Errors are logged at once: the other nodes may take hours.
async fn finish_all<'a, T>(
    nodes: impl IntoIterator<Item = (&'a str, impl Future<Output = Result<T, OsError>>)>,
) -> Result<Vec<T>, OsError> {
    let done = join_all(nodes.into_iter().map(|(node, run)| async move {
        let r = run.await;
        if let Err(e) = &r {
            tracing::error!(node, "{e}");
        }
        r
    }))
    .await;
    done.into_iter().collect()
}

/// Who may log in to a deployed node, and the host key it presents.
struct Login<'a> {
    /// Public key of `ssh.key`.
    authorized: &'a str,
    host_key: &'a HostKey,
}

/// Write the OS to `n` through Ironic, unless it is there already.
async fn deploy(
    loaded: &LoadedKit,
    pxe: &Pxe,
    c: &IronicClient,
    target: Target<'_>,
    n: &Node,
    login: &Login<'_>,
    opts: &OsOptions,
) -> Result<kiti_ironic::Node, OsError> {
    let image = target.image;
    let user = &n.ssh.as_ref().expect("selected").user;
    let mac = n.mac.as_deref().expect("selected");
    let known = c.node(&n.name).await?;
    if let Some(node) = &known
        && (node.provision_state == "active" || deploying(node))
    {
        same_image(node, image, &n.name)?;
        if deploying(node) {
            tracing::info!(node = %n.name, "already being deployed: waiting for it");
            // Where the earlier run got to is unknown: its whole time.
            wait_deployed(c, n, MANUAL_TIMEOUT, opts).await?;
        } else if n.bmc.is_none() {
            // It powered itself off; the earlier run may not have asked.
            opts.ask(&n.name, ManualStep::PowerOnFromDisk);
        }
        return Ok(node.clone());
    }
    let cfg = driver_settings(loaded, n)?;
    let node = if let Some(node) = known {
        // Interrupted between the node and its port.
        let ports = c.ports(&node.uuid).await?;
        if !ports.iter().any(|p| p.eq_ignore_ascii_case(mac)) {
            c.create_port(&node.uuid, mac).await?;
        }
        node
    } else {
        enroll(c, n, &cfg).await?
    };
    to_available(c, &n.name, &cfg).await?;
    c.patch_node(&n.name, &instance_info(&image.url, &image.sha256, pxe))
        .await?;
    let proxy = package_proxy(loaded);
    let custom = Customisation {
        ntp: &loaded.kit.spec.host.ntp,
        packages: &pxe.packages,
        extra: &pxe.user_data,
        proxy: proxy.as_ref().map(|(h, s)| (h.as_deref(), s.as_deref())),
        apt: target.apt,
    };
    let drive = config_drive(
        &node.uuid,
        n,
        &custom_user_data(&n.name, user, login.authorized, login.host_key, &custom),
        &network_data(n, mac, &pxe.network, &loaded.kit.spec.host.dns),
    );
    tracing::info!(node = %n.name, "deploying");
    c.provision(
        &n.name,
        "active",
        Some(serde_json::json!({ "configdrive": drive })),
    )
    .await?;
    wait_deployed(c, n, Duration::from_mins(10), opts).await?;
    Ok(node)
}

/// Whether Ironic is writing the OS to the node (or waits for its deploy
/// ramdisk).
fn deploying(node: &kiti_ironic::Node) -> bool {
    matches!(
        node.provision_state.as_str(),
        "deploying" | "wait call-back" | "deploy hold"
    )
}

/// Refuse a node on which Ironic writes, or wrote, another image than the
/// kit's: finishing it would record the wrong one.
fn same_image(node: &kiti_ironic::Node, image: &Image, name: &str) -> Result<(), OsError> {
    let Some(info) = &node.instance_info else {
        return Ok(());
    };
    match (&info.image_os_hash_algo, &info.image_os_hash_value) {
        (Some(algo), Some(sha)) if algo == "sha256" && *sha != image.sha256 => {
            Err(OsError::OtherImage(name.to_owned()))
        }
        _ => Ok(()),
    }
}

/// Wait until the requested deploy is done, asking for what a person has
/// to do for a node without a BMC. `ramdisk`: how long Ironic may take to
/// wait for the deploy ramdisk of such a node.
async fn wait_deployed(
    c: &IronicClient,
    n: &Node,
    ramdisk: Duration,
    opts: &OsOptions,
) -> Result<(), OsError> {
    if n.bmc.is_some() {
        c.wait_provision(&n.name, "active", DEPLOY_TIMEOUT).await?;
        return Ok(());
    }
    let node = c.wait_ramdisk(&n.name, ramdisk).await?;
    if node.provision_state != "active" {
        opts.ask(&n.name, ManualStep::PowerOnNetworkBoot);
        c.wait_provision(&n.name, "active", MANUAL_TIMEOUT).await?;
    }
    opts.ask(&n.name, ManualStep::PowerOnFromDisk);
    Ok(())
}

/// How Ironic manages `n`, from the kit. Contains the BMC password.
fn driver_settings(loaded: &LoadedKit, n: &Node) -> Result<DriverConfig, OsError> {
    let Some(bmc) = &n.bmc else {
        return Ok(DriverConfig::manual());
    };
    let password = bmc.password.resolve(&loaded.base_dir)?;
    let mut cfg = kiti_ironic::driver_config(bmc, &password)?;
    if bmc.ca_file.is_some() {
        cfg.set_ca_file(&Ironic::bmc_ca_path(&n.name));
    }
    Ok(cfg)
}

/// Create the node, with its port, in Ironic.
async fn enroll(
    c: &IronicClient,
    n: &Node,
    cfg: &DriverConfig,
) -> Result<kiti_ironic::Node, OsError> {
    tracing::info!(node = %n.name, driver = cfg.driver, "enrolling");
    let node = c.create_node(&ironic_node(n, cfg, cpu_arch())).await?;
    c.create_port(&node.uuid, n.mac.as_deref().expect("selected"))
        .await?;
    Ok(node)
}

/// Give Ironic the BMC settings of the kit, which may have been corrected
/// (it masks passwords, so there is nothing to compare). Returns whether it
/// has all of them now: a node that was deployed keeps its driver and
/// interfaces until it is torn down, and one in any other state is left
/// alone.
async fn update_driver(
    c: &IronicClient,
    node: &kiti_ironic::Node,
    cfg: &DriverConfig,
) -> Result<bool, OsError> {
    let same = node.driver.as_deref() == Some(cfg.driver);
    let mut ops = vec![serde_json::json!({
        "op": "add", "path": "/driver_info", "value": cfg.driver_info,
    })];
    match node.provision_state.as_str() {
        "enroll" | "manageable" | "available" => {}
        "deploy failed" | "active" | "error" if same => {
            c.patch_node(&node.uuid, &ops.into()).await?;
            return Ok(false);
        }
        _ => return Ok(false),
    }
    if !same {
        c.change_driver(&node.uuid, cfg.driver, &cfg.driver_info)
            .await?;
    }
    let own = [
        ("boot_interface", cfg.boot_interface),
        ("deploy_interface", "direct"),
    ];
    for (k, v) in own.iter().chain(cfg.interfaces) {
        ops.push(serde_json::json!({ "op": "add", "path": format!("/{k}"), "value": v }));
    }
    c.patch_node(&node.uuid, &ops.into()).await?;
    Ok(true)
}

/// What [`to_available`] does next for a settled node.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    Done,
    /// Request this provision target.
    Request(&'static str),
    /// Stop: the node cannot get there by itself.
    Fail,
}

/// The way from a settled `state` to `available`. `managing`: `manage`
/// was already requested, so `enroll` again means it failed (BMC
/// unreachable, bad credentials or certificate).
fn next_step(state: &str, managing: bool) -> Step {
    match state {
        "available" => Step::Done,
        "enroll" if managing => Step::Fail,
        "enroll" => Step::Request("manage"),
        "manageable" => Step::Request("provide"),
        // A failed earlier attempt: tear down, then start over.
        "deploy failed" => Step::Request("deleted"),
        _ => Step::Fail,
    }
}

/// Walk the node to `available` with the BMC settings `cfg` (verify BMC
/// access; no cleaning).
async fn to_available(c: &IronicClient, id: &str, cfg: &DriverConfig) -> Result<(), OsError> {
    let t = Duration::from_mins(10);
    let mut managing = false;
    let mut updated = false;
    loop {
        let node = c.wait_settled(id, t).await?;
        if !updated {
            updated = update_driver(c, &node, cfg).await?;
        }
        match next_step(&node.provision_state, managing) {
            Step::Done => return Ok(()),
            Step::Request(target) => {
                managing |= target == "manage";
                c.provision(id, target, None).await?;
            }
            Step::Fail if node.provision_state == "enroll" => {
                return Err(OsError::Bmc {
                    node: id.to_owned(),
                    error: node
                        .last_error
                        .unwrap_or_else(|| "verification failed".into()),
                });
            }
            Step::Fail => {
                return Err(kiti_ironic::IronicError::Provision {
                    node: id.to_owned(),
                    state: node.provision_state,
                    error: node.last_error.unwrap_or_default(),
                }
                .into());
            }
        }
    }
}

/// Connect with the pinned host key until it works, then let cloud-init
/// finish.
async fn ssh_ready(loaded: &LoadedKit, n: &Node, timeout: Duration) -> Result<Remote, OsError> {
    let cfg = kiti_nodes::ssh_config(
        n,
        &loaded.kit.spec.nodes,
        &loaded.base_dir,
        UnknownHosts::Reject,
    )?;
    let start = Instant::now();
    let transport = loop {
        match kiti_ssh::SshTransport::connect(cfg.clone()).await {
            Ok(t) => break t,
            Err(e) if start.elapsed() > timeout => {
                return Err(OsError::SshTimeout {
                    node: n.name.clone(),
                    waited: timeout,
                    last: e.to_string(),
                });
            }
            Err(e) => tracing::debug!(node = %n.name, error = %e, "SSH not ready"),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    };
    let remote = Remote::new(n.name.clone(), Arc::new(transport));
    // 0: done, 2: done with recoverable errors; both leave a usable node.
    let ok = remote
        .probe(["cloud-init", "status", "--wait"])
        .await
        .unwrap_or(false);
    if !ok {
        tracing::warn!(node = %n.name, "cloud-init reported errors");
    }
    Ok(remote)
}

/// Add `args` to the installed OS's kernel command line (`grubby` on the
/// RHEL family, a `/etc/default/grub.d` drop-in and `update-grub` on the
/// Debian family), reboot once and check `/proc/cmdline`.
async fn kernel_args(
    loaded: &LoadedKit,
    r: &Remote,
    n: &Node,
    args: &[String],
) -> Result<(), OsError> {
    let cmdline = |r: &Remote| {
        let r = r.clone();
        async move {
            let out = r.read("/proc/cmdline").await?.unwrap_or_default();
            Ok::<_, OsError>(String::from_utf8_lossy(&out).into_owned())
        }
    };
    if args.is_empty() || has_kernel_args(&cmdline(r).await?, args) {
        return Ok(());
    }
    let has = |tool: &'static str| r.probe(["sh", "-c", "command -v \"$1\"", "sh", tool]);
    if has("grubby").await? {
        let joined = args.join(" ");
        r.run(["grubby", "--update-kernel=ALL", &format!("--args={joined}")])
            .await?;
    } else if has("update-grub").await? {
        r.write(
            "/etc/default/grub.d/90-kiti.cfg",
            grub_dropin(args).as_bytes(),
            0o644,
        )
        .await?;
        r.run(["update-grub"]).await?;
    } else {
        return Err(OsError::KernelArgs {
            node: n.name.clone(),
            reason: "neither grubby nor update-grub on the node".into(),
        });
    }
    tracing::info!(node = %n.name, "rebooting for the kernel arguments");
    // The connection drops with the reboot: the result does not matter.
    let _ = r
        .exec(kiti_exec::Cmd::new(["systemctl", "reboot"]).sudo(true))
        .await;
    tokio::time::sleep(Duration::from_secs(15)).await;
    let r = ssh_ready(loaded, n, SSH_TIMEOUT).await?;
    if !has_kernel_args(&cmdline(&r).await?, args) {
        return Err(OsError::KernelArgs {
            node: n.name.clone(),
            reason: "the arguments are not in /proc/cmdline after the reboot".into(),
        });
    }
    Ok(())
}

/// Undeploy one node (enrolled again if Ironic lost it) and delete it
/// from Ironic.
async fn undeploy(
    loaded: &LoadedKit,
    c: &IronicClient,
    n: &Node,
    opts: &OsOptions,
) -> Result<(), OsError> {
    let t = Duration::from_mins(15);
    let mut node = if let Some(node) = c.node(&n.name).await? {
        let node = c.wait_settled(&n.name, t).await.unwrap_or(node);
        // The settings Ironic has may do, so this is no reason to stop.
        let updated = match driver_settings(loaded, n) {
            Ok(cfg) => update_driver(c, &node, &cfg).await.map(|_| ()),
            Err(e) => Err(e),
        };
        if let Err(e) = updated {
            tracing::warn!(node = %n.name, "BMC settings of the kit not used: {e}");
        }
        node
    } else {
        let node = enroll(c, n, &driver_settings(loaded, n)?).await?;
        c.wait_settled(&n.name, t).await.unwrap_or(node)
    };
    if node.provision_state == "enroll" {
        c.provision(&n.name, "manage", None).await?;
        node = c.wait_settled(&n.name, t).await?;
    }
    match node.provision_state.as_str() {
        "active" | "deploy failed" | "error" | "wait call-back" => {
            tracing::info!(node = %n.name, "undeploying");
            c.provision(&n.name, "deleted", None).await?;
            c.wait_provision(&n.name, "available", t).await?;
            if n.bmc.is_none() {
                opts.ask(&n.name, ManualStep::PowerOff);
            }
        }
        // `manage` failed: the BMC cannot be reached, so the machine
        // cannot be powered off either.
        "enroll" => tracing::warn!(
            node = %n.name,
            error = node.last_error.as_deref().unwrap_or_default(),
            "BMC not usable: the machine was not powered off"
        ),
        _ => {
            c.power(&n.name, "power off").await?;
            if n.bmc.is_none() {
                opts.ask(&n.name, ManualStep::PowerOff);
            }
        }
    }
    c.delete_node(&n.name).await?;
    Ok(())
}

/// Undeploy the selected nodes (all when `names` is empty) and remove them
/// from Ironic; stops Ironic when no provisioned node is left. Requests
/// for nodes without a BMC are logged: see [`deprovision_with`].
pub async fn deprovision(loaded: &LoadedKit, names: &[String]) -> Result<OsReport, OsError> {
    Box::pin(deprovision_with(loaded, names, &OsOptions::default())).await
}

/// [`deprovision`], telling `opts.operator` to power off nodes without a
/// BMC.
pub async fn deprovision_with(
    loaded: &LoadedKit,
    names: &[String],
    opts: &OsOptions,
) -> Result<OsReport, OsError> {
    let pxe = pxe(loaded)?;
    let nodes = select(loaded, names)?;
    let ws = Workspace::new(&loaded.base_dir);
    let ironic = ironic_for(loaded, pxe, &ws)?;
    let access = kiti_day0::registry_access(loaded)?;
    let endpoint: IronicEndpoint = ironic.up(&access).await?;
    let c = IronicClient::new(&endpoint)?;
    let mut reports = Vec::new();
    for n in nodes {
        // Unknown to Ironic and not provisioned (a failed first attempt):
        // nothing to undo, and its BMC may not even be usable.
        let known = c.node(&n.name).await?.is_some();
        if known || marker(&ws, &n.name).exists() {
            undeploy(loaded, &c, n, opts).await?;
        }
        let dir = node_dir(&ws, &n.name);
        match std::fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(&dir)(e)),
            _ => {}
        }
        reports.push(OsNodeReport {
            name: n.name.clone(),
            action: OsAction::Deprovisioned,
        });
    }
    let left = loaded
        .kit
        .spec
        .nodes
        .iter()
        .any(|n| marker(&ws, &n.name).exists());
    // Another run may still install a node, which has no marker yet.
    let ironic = ironic.with_unfinished(unfinished(loaded));
    let keep = left || ironic.in_use(&endpoint).await?;
    if !keep {
        ironic.down().await?;
    }
    Ok(OsReport {
        kit: loaded.kit.metadata.name.clone(),
        provider: "pxe".into(),
        nodes: reports,
        ironic: if keep {
            IronicState::Running
        } else {
            IronicState::Stopped
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded(yaml: &str) -> (tempfile::TempDir, LoadedKit) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("kit.yaml");
        std::fs::write(&p, yaml).unwrap();
        let l = kiti_config::Loader::new().load(&p).unwrap();
        (d, l)
    }

    const KIT: &str = "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: t}\nspec:\n  \
        cluster: {provider: rke2}\n  os:\n    provider: pxe\n    image: {url: 'https://example.com/i.img', checksum: 'sha256:00'}\n    \
        network: {interface: br, address: 10.0.0.1, rangeStart: 10.0.0.100, rangeEnd: 10.0.0.199}\n  \
        nodes:\n    \
        - {name: a, address: 10.0.0.11, mac: '52:54:00:00:00:01', roles: [control-plane], \
           ssh: {user: kiti, key: {file: k}}, bmc: {address: 'redfish://b/redfish/v1/Systems/1', username: u, password: {env: P}}}\n    \
        - {name: b, address: 10.0.0.12, roles: [worker], ssh: {user: kiti}}\n    \
        - {name: c, address: 10.0.0.13, mac: '52:54:00:00:00:03', roles: [worker], ssh: {user: kiti, key: {file: k}}}\n";

    #[test]
    fn unfinished_nodes_have_a_directory_and_no_marker() {
        let (_d, l) = loaded(KIT);
        let ws = Workspace::new(&l.base_dir);
        assert!(unfinished(&l).is_empty());
        // `gone` was deleted from the kit: no run would ever finish it.
        for n in ["c", "a", "gone"] {
            std::fs::create_dir_all(node_dir(&ws, n)).unwrap();
        }
        assert_eq!(unfinished(&l), ["a", "c"]);
        std::fs::write(marker(&ws, "a"), "{}").unwrap();
        assert_eq!(unfinished(&l), ["c"]);
    }

    #[test]
    fn provisioned_nodes_are_read_from_markers() {
        let (d, l) = loaded(KIT);
        assert!(provisioned(&l).is_empty());
        let dir = d.path().join(".kiti/os/b");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("provisioned.json"),
            r#"{"image":"https://example.com/i.img","ironicUuid":"u-1"}"#,
        )
        .unwrap();
        assert_eq!(
            provisioned(&l),
            [ProvisionedNode {
                name: "b".into(),
                image: Some("https://example.com/i.img".into()),
                ironic_uuid: Some("u-1".into()),
            }]
        );
    }

    #[test]
    fn selection_checks_nodes() {
        let (_d, l) = loaded(KIT);
        assert_eq!(select(&l, &["a".into()]).unwrap().len(), 1);
        // No BMC: provisioned by hand (manual management).
        assert_eq!(select(&l, &["c".into()]).unwrap().len(), 1);
        assert!(matches!(
            select(&l, &["zz".into()]),
            Err(OsError::UnknownNode(_))
        ));
        let e = select(&l, &[]).unwrap_err();
        assert!(
            matches!(e, OsError::Unsupported { ref node, .. } if node == "b"),
            "{e:?}"
        );
    }

    #[test]
    fn manual_requests_reach_the_operator() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let s = seen.clone();
        let opts = OsOptions {
            operator: Some(Arc::new(move |r: &ManualRequest| {
                s.lock().unwrap().push(r.clone());
            })),
        };
        opts.ask("bm-1", ManualStep::PowerOnNetworkBoot);
        opts.ask("bm-1", ManualStep::PowerOff);
        let got = seen.lock().unwrap().clone();
        assert_eq!(got.len(), 2);
        assert!(
            got[0].message().contains("boot it from the network"),
            "{got:?}"
        );
        assert!(got[1].message().contains("power the machine off"));
        let r = ManualRequest {
            node: "bm-1".into(),
            step: ManualStep::PowerOnFromDisk,
        };
        assert!(r.message().contains("from its disk"));
        assert_eq!(
            serde_json::to_value(&r).unwrap(),
            serde_json::json!({"node": "bm-1", "step": "powerOnFromDisk"})
        );
        // Without an operator: logged only.
        OsOptions::default().ask("bm-1", ManualStep::PowerOff);
    }

    #[test]
    fn per_node_images() {
        let kit = KIT.replace(
            "    network:",
            "    nodeImages: {c: {url: 'https://example.com/rt.img', checksum: 'sha256:11'}}\n    network:",
        );
        let (_d, l) = loaded(&kit);
        let p = pxe(&l).unwrap();
        assert_eq!(p.image_for("a").url.as_str(), "https://example.com/i.img");
        assert_eq!(p.image_for("c").url.as_str(), "https://example.com/rt.img");
    }

    #[test]
    fn steps_to_available() {
        assert_eq!(next_step("enroll", false), Step::Request("manage"));
        assert_eq!(next_step("manageable", true), Step::Request("provide"));
        assert_eq!(next_step("available", true), Step::Done);
        assert_eq!(next_step("deploy failed", false), Step::Request("deleted"));
        // `manage` failed: back in `enroll`; stop instead of looping.
        assert_eq!(next_step("enroll", true), Step::Fail);
        // Only a failed deploy is torn down.
        assert_eq!(next_step("active", false), Step::Fail);
        assert_eq!(next_step("wait call-back", false), Step::Fail);
        assert_eq!(next_step("clean failed", true), Step::Fail);
    }

    #[test]
    fn report_summary() {
        let r = OsReport {
            kit: "t".into(),
            provider: "pxe".into(),
            nodes: vec![OsNodeReport {
                name: "a".into(),
                action: OsAction::Provisioned,
            }],
            ironic: IronicState::Running,
        };
        let s = r.summary();
        assert!(s.contains("Provisioned") && s.contains("running"), "{s}");
    }

    /// The state of the one node a fake Ironic has.
    #[derive(Default)]
    struct Fake {
        node: Option<serde_json::Value>,
        /// Provision states taken one after the other, one per answer.
        next: std::collections::VecDeque<&'static str>,
        /// MACs of its ports.
        ports: Vec<String>,
        /// Provision state in which `manage` ends.
        managed: &'static str,
    }

    fn state(fake: &mut Fake, state: &str) {
        let node = fake.node.as_mut().unwrap();
        node["provision_state"] = state.into();
        node["target_provision_state"] = match state {
            "deploying" | "wait call-back" | "deploy failed" => "active".into(),
            _ => serde_json::Value::Null,
        };
    }

    struct Api(Arc<std::sync::Mutex<Fake>>);

    impl wiremock::Respond for Api {
        fn respond(&self, r: &wiremock::Request) -> wiremock::ResponseTemplate {
            use serde_json::{Value, json};
            let mut fake = self.0.lock().unwrap();
            let body: Value = serde_json::from_slice(&r.body).unwrap_or_default();
            let ok = |v: Value| wiremock::ResponseTemplate::new(200).set_body_json(v);
            match (r.method.as_str(), r.url.path()) {
                ("GET", "/v1/ports") => {
                    let ports: Vec<Value> =
                        fake.ports.iter().map(|m| json!({ "address": m })).collect();
                    ok(json!({ "ports": ports }))
                }
                ("POST", "/v1/ports") => {
                    fake.ports.push(body["address"].as_str().unwrap().into());
                    ok(body)
                }
                ("POST", "/v1/nodes") => {
                    let mut node = body;
                    node["uuid"] = "u-1".into();
                    fake.node = Some(node);
                    state(&mut fake, "enroll");
                    ok(fake.node.clone().unwrap())
                }
                ("PUT", _) => {
                    let to = match body["target"].as_str().unwrap() {
                        "manage" => fake.managed,
                        "active" => "active",
                        _ => "available",
                    };
                    state(&mut fake, to);
                    ok(Value::Null)
                }
                ("GET", _) if fake.node.is_some() => {
                    let now = fake.node.clone().unwrap();
                    if let Some(s) = fake.next.pop_front() {
                        state(&mut fake, s);
                    }
                    ok(now)
                }
                ("PATCH", _) => {
                    // As Ironic: no other interfaces once deployed.
                    let node = fake.node.as_mut().unwrap();
                    let free = ["enroll", "manageable", "available"]
                        .contains(&node["provision_state"].as_str().unwrap());
                    for op in body.as_array().unwrap() {
                        let field = &op["path"].as_str().unwrap()[1..];
                        if field.ends_with("_interface") && !free && node[field] != op["value"] {
                            return wiremock::ResponseTemplate::new(400);
                        }
                        node[field] = op["value"].clone();
                    }
                    ok(Value::Null)
                }
                _ => wiremock::ResponseTemplate::new(404),
            }
        }
    }

    /// A fake Ironic in front of the kit [`KIT`].
    struct Lab {
        server: wiremock::MockServer,
        fake: Arc<std::sync::Mutex<Fake>>,
        dir: tempfile::TempDir,
        kit: LoadedKit,
        client: IronicClient,
        asked: Arc<std::sync::Mutex<Vec<ManualRequest>>>,
        opts: OsOptions,
    }

    const PASSWORD: &str = "new-bmc-password";

    impl Lab {
        async fn new() -> Self {
            Self::with(KIT).await
        }

        async fn with(kit: &str) -> Self {
            let (dir, kit) = loaded(&kit.replace("{env: P}", "{file: p}"));
            std::fs::write(dir.path().join("p"), PASSWORD).unwrap();
            let fake = Arc::new(std::sync::Mutex::new(Fake {
                managed: "manageable",
                ..Fake::default()
            }));
            let server = wiremock::MockServer::start().await;
            wiremock::Mock::given(wiremock::matchers::any())
                .respond_with(Api(fake.clone()))
                .mount(&server)
                .await;
            let ca = kiti_pki::Pki::open(dir.path())
                .ensure_ca(&kiti_pki::CaOptions::default())
                .unwrap();
            let url: url::Url = server.uri().parse().unwrap();
            let client = IronicClient::new(&IronicEndpoint {
                api: url.clone(),
                ca_pem: ca.cert_pem().as_bytes().to_vec(),
                username: "kiti".into(),
                password: secrecy::SecretString::from("pw"),
                http: url.clone(),
                deploy_kernel: url.clone(),
                deploy_ramdisk: url,
                postponed: false,
            })
            .unwrap();
            let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
            let a = asked.clone();
            let opts = OsOptions {
                operator: Some(Arc::new(move |r: &ManualRequest| {
                    a.lock().unwrap().push(r.clone());
                })),
            };
            Self {
                server,
                fake,
                dir,
                kit,
                client,
                asked,
                opts,
            }
        }

        /// The node is known, with its port; its states follow each other.
        fn node(&self, name: &str, states: &[&'static str]) {
            let n = self.kit.kit.spec.nodes.iter().find(|n| n.name == name);
            let mut fake = self.fake.lock().unwrap();
            fake.node = Some(serde_json::json!({
                "uuid": "u-1", "name": name,
                "driver": if name == "a" { "redfish" } else { "manual-management" },
                "boot_interface": "ipxe",
                "deploy_interface": "direct",
                "driver_info": { "redfish_address": "https://old", "redfish_password": "******" },
                "instance_info": { "image_os_hash_algo": "sha256", "image_os_hash_value": "raw" },
            }));
            fake.ports = vec![n.unwrap().mac.clone().unwrap()];
            fake.next = states[1..].iter().copied().collect();
            state(&mut fake, states[0]);
        }

        async fn deploy(&self, name: &str) -> Result<kiti_ironic::Node, OsError> {
            let n = self.kit.kit.spec.nodes.iter().find(|n| n.name == name);
            let image = Image {
                url: "https://example.com/os.raw".into(),
                sha256: "raw".into(),
                source: "sha256:00".into(),
            };
            let target = Target {
                image: &image,
                apt: None,
            };
            let login = Login {
                authorized: "ssh-ed25519 AAAA",
                host_key: &keys::host_key(self.dir.path(), name).unwrap(),
            };
            let pxe = pxe(&self.kit).unwrap();
            let run = deploy(
                &self.kit,
                pxe,
                &self.client,
                target,
                n.unwrap(),
                &login,
                &self.opts,
            );
            tokio::time::timeout(Duration::from_secs(20), run)
                .await
                .expect("ends")
        }

        /// The changes requested so far: provision targets and, for other
        /// calls, `METHOD path`.
        async fn changes(&self) -> Vec<String> {
            let all = self.server.received_requests().await.unwrap();
            all.iter()
                .filter(|r| r.method.as_str() != "GET")
                .map(|r| match r.method.as_str() {
                    "PUT" => {
                        let b: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
                        b["target"].as_str().unwrap().to_owned()
                    }
                    m => format!("{m} {}", r.url.path()),
                })
                .collect()
        }

        fn steps(&self) -> Vec<ManualStep> {
            self.asked.lock().unwrap().iter().map(|r| r.step).collect()
        }

        fn known(&self) -> serde_json::Value {
            self.fake.lock().unwrap().node.clone().unwrap()
        }
    }

    #[tokio::test]
    async fn rerun_waits_for_a_node_being_deployed() {
        for now in ["deploying", "wait call-back"] {
            let lab = Lab::new().await;
            lab.node("a", &[now, "active"]);
            lab.deploy("a").await.unwrap();
            assert_eq!(lab.changes().await, [""; 0], "{now}");
        }
    }

    #[tokio::test]
    async fn rerun_repeats_the_manual_request() {
        let lab = Lab::new().await;
        lab.node("c", &["wait call-back", "wait call-back", "active"]);
        lab.deploy("c").await.unwrap();
        assert_eq!(lab.changes().await, [""; 0]);
        let both = [ManualStep::PowerOnNetworkBoot, ManualStep::PowerOnFromDisk];
        assert_eq!(lab.steps(), both);

        // The image was written in the meantime: no network boot any more.
        let lab = Lab::new().await;
        lab.node("c", &["deploying", "active"]);
        lab.deploy("c").await.unwrap();
        assert_eq!(lab.changes().await, [""; 0]);
        assert_eq!(lab.steps(), [ManualStep::PowerOnFromDisk]);
    }

    #[tokio::test]
    async fn an_awaited_deploy_that_fails_is_an_error() {
        let lab = Lab::new().await;
        lab.node("a", &["deploying", "deploy failed"]);
        let e = lab.deploy("a").await.unwrap_err();
        assert!(e.to_string().contains("deploy failed"), "{e}");
        assert_eq!(lab.changes().await, [""; 0]);
        // The next run starts over.
        lab.deploy("a").await.unwrap();
        let changes = lab.changes().await;
        assert!(changes.contains(&"deleted".into()), "{changes:?}");
        assert_eq!(changes.last().unwrap(), "active");
    }

    #[tokio::test]
    async fn every_node_finishes_though_one_fails() {
        let finished = std::sync::atomic::AtomicBool::new(false);
        let run = |name: &'static str| {
            let finished = &finished;
            async move {
                if name == "b" {
                    return Err(OsError::Unreachable(name.into()));
                }
                tokio::task::yield_now().await;
                finished.store(true, std::sync::atomic::Ordering::Relaxed);
                if name == "c" {
                    return Err(OsError::UnknownNode(name.into()));
                }
                Ok(name)
            }
        };
        let all = ["a", "b", "c"].map(|n| (n, run(n)));
        let e = finish_all(all).await.unwrap_err();
        assert!(matches!(e, OsError::Unreachable(_)), "{e:?}");
        assert!(finished.load(std::sync::atomic::Ordering::Relaxed));
        let all = ["a", "d"].map(|n| (n, run(n)));
        assert_eq!(finish_all(all).await.unwrap(), ["a", "d"]);
    }

    #[tokio::test]
    async fn corrected_bmc_settings_reach_ironic() {
        for now in ["enroll", "manageable", "available", "deploy failed"] {
            let lab = Lab::new().await;
            lab.node("a", &[now]);
            lab.deploy("a").await.unwrap();
            let info = lab.known()["driver_info"].clone();
            assert_eq!(info["redfish_password"], PASSWORD, "{now}");
            assert_eq!(info["redfish_address"], "https://b", "{now}");
            // Before Ironic uses them.
            assert_eq!(lab.changes().await[0], "PATCH /v1/nodes/u-1", "{now}");
        }
    }

    #[tokio::test]
    async fn a_corrected_protocol_reaches_ironic() {
        let kit = KIT.replace(
            "redfish://b/redfish/v1/Systems/1'",
            "ipmi://b', protocol: ipmi",
        );
        for now in ["enroll", "deploy failed"] {
            let lab = Lab::with(&kit).await;
            lab.node("a", &[now]);
            lab.deploy("a").await.unwrap();
            let node = lab.known();
            assert_eq!(node["driver"], "ipmi", "{now}");
            assert_eq!(node["driver_info"]["ipmi_password"], PASSWORD, "{now}");
            // The interfaces of the old driver go with it.
            let all = lab.server.received_requests().await.unwrap();
            assert!(
                all.iter()
                    .any(|r| r.url.query() == Some("reset_interfaces=true")),
                "{now}"
            );
        }
        // Same driver, another boot interface: refused until torn down.
        let kit = KIT.replace("Systems/1'", "Systems/1', protocol: redfish-virtualmedia");
        let lab = Lab::with(&kit).await;
        lab.node("a", &["deploy failed"]);
        lab.deploy("a").await.unwrap();
        assert_eq!(lab.known()["boot_interface"], "redfish-virtual-media");
    }

    #[tokio::test]
    async fn a_refused_bmc_shows_no_password() {
        let lab = Lab::new().await;
        lab.node("a", &["enroll"]);
        lab.fake.lock().unwrap().managed = "enroll";
        let e = lab.deploy("a").await.unwrap_err();
        assert!(matches!(e, OsError::Bmc { .. }), "{e:?}");
        assert!(!format!("{e} {e:?}").contains(PASSWORD));
    }

    #[tokio::test]
    async fn a_missing_port_is_created() {
        let lab = Lab::new().await;
        lab.node("a", &["enroll"]);
        lab.fake.lock().unwrap().ports.clear();
        lab.deploy("a").await.unwrap();
        lab.fake.lock().unwrap().ports[0].make_ascii_uppercase();
        let ports = || lab.fake.lock().unwrap().ports.len();
        assert_eq!(ports(), 1);
        // Known, whatever its case: not created twice.
        state(&mut lab.fake.lock().unwrap(), "available");
        lab.deploy("a").await.unwrap();
        assert_eq!(ports(), 1);
    }

    #[tokio::test]
    async fn undeploy_uses_the_corrected_bmc_settings() {
        let lab = Lab::new().await;
        lab.node("a", &["active"]);
        let n = &lab.kit.kit.spec.nodes[0];
        // The fake keeps its node: what was sent before `deleted` counts.
        undeploy(&lab.kit, &lab.client, n, &lab.opts).await.ok();
        assert_eq!(lab.changes().await[..2], ["PATCH /v1/nodes/u-1", "deleted"]);
        // Without the password: as before, with the settings Ironic has.
        std::fs::remove_file(lab.dir.path().join("p")).unwrap();
        let before = lab.changes().await.len();
        state(&mut lab.fake.lock().unwrap(), "active");
        undeploy(&lab.kit, &lab.client, n, &lab.opts).await.ok();
        assert_eq!(lab.changes().await[before], "deleted");
    }

    #[tokio::test]
    async fn undeploy_repeats_a_failed_teardown() {
        let lab = Lab::new().await;
        lab.node("a", &["error"]);
        let n = &lab.kit.kit.spec.nodes[0];
        undeploy(&lab.kit, &lab.client, n, &lab.opts).await.unwrap();
        assert_eq!(
            lab.changes().await,
            ["PATCH /v1/nodes/u-1", "deleted", "DELETE /v1/nodes/a"]
        );
        assert_eq!(lab.known()["driver_info"]["redfish_password"], PASSWORD);
    }

    #[tokio::test]
    async fn rerun_asks_to_power_on_an_installed_node() {
        let lab = Lab::new().await;
        lab.node("c", &["active"]);
        lab.deploy("c").await.unwrap();
        assert_eq!(lab.changes().await, [""; 0]);
        assert_eq!(lab.steps(), [ManualStep::PowerOnFromDisk]);
        let message = lab.asked.lock().unwrap()[0].message();
        assert!(message.contains("already running"), "{message}");
        // With a BMC, Ironic powers it on.
        lab.node("a", &["active"]);
        lab.deploy("a").await.unwrap();
        assert_eq!(lab.steps().len(), 1);
    }

    #[tokio::test]
    async fn another_image_on_the_node_is_not_recorded() {
        for now in ["active", "deploying"] {
            let lab = Lab::new().await;
            lab.node("a", &[now, "active"]);
            // The kit's image: finished.
            lab.deploy("a").await.unwrap();
            lab.node("a", &[now, "active"]);
            lab.fake.lock().unwrap().node.as_mut().unwrap()["instance_info"]["image_os_hash_value"] =
                "other".into();
            let e = lab.deploy("a").await.unwrap_err();
            assert!(e.to_string().contains("another image"), "{e}");
            assert_eq!(lab.changes().await, [""; 0]);
        }
    }
}

// SPDX-License-Identifier: Apache-2.0
//! Cluster API + Metal3 clusters with the RKE2 bootstrap and control-plane
//! provider, installed from empty machines with BMCs.
//!
//! - **Management cluster**: a KIND cluster on the Day-0 host
//!   (`<kit>-mgmt`, through [`kiti_kind`], pulling through the Day-0
//!   registry); its kubeconfig is kept below `.kiti/run/capi/`. Or an
//!   existing cluster (`spec.cluster.management`), never created or deleted.
//! - **Providers** ([`providers`]): cert-manager, Cluster API core, the RKE2
//!   bootstrap and control-plane providers, Metal3 IPAM, CAPM3 and the Bare
//!   Metal Operator, from pinned release manifests; BMO talks to kiti's
//!   Ironic ([`kiti_ironic`]) over TLS with basic auth.
//! - **Hosts and workload** ([`render`]): a `BareMetalHost` per kit node,
//!   the `Cluster`, an `RKE2ControlPlane` (kube-vip holds the API VIP) and
//!   a `MachineDeployment` for workers. The OS image and the RKE2 artifacts
//!   are served by Ironic's HTTP server; every image comes through the Day-0
//!   registry.
//! - **Readiness** ([`status`]): every host provisioned, every Machine
//!   `Running` and `Ready`, every kit node a `Ready` workload Node.
//! - **Host keys** ([`hostkeys`]): read from every Ready node over the
//!   workload API and pinned, so SSH to the nodes needs no trust on first use.

mod error;
mod fetch;
pub mod hostkeys;
#[cfg(test)]
mod mock;
#[cfg(test)]
mod namespace_tests;
pub mod providers;
pub mod render;
pub mod status;
pub mod subst;

use std::collections::BTreeSet;
use std::future::Future;
use std::path::PathBuf;
use std::time::Duration;

use kiti_api::v1alpha1::{
    CapiCluster, CapiInfrastructure, Cluster, ClusterNetwork, KindCluster, Metal3, Node, Role,
};
use kiti_artifact::{Cache, Digest, Downloader};
use kiti_config::LoadedKit;
use kiti_core::Workspace;
use kiti_day0::RegistryAccess;
use kiti_ironic::{Ironic, IronicEndpoint};
use kiti_kind::{BuildOutcome, Kind};
use kiti_kube::{
    ApplyAction, ApplyOptions, ApplySetOptions, DeleteOptions, DynamicObject, Inventory,
    KubeClient, NamespaceOwner, ObjectRef, Propagation, WaitOptions,
};
use kiti_nodes::{Arch, ClusterOutcome, ClusterReport, NodeAction, NodeReport};
use kiti_rke2::{RELEASES, Release};
use kube::api::{Api, ListParams, Patch, PatchParams};
use secrecy::{ExposeSecret, SecretString};
use serde_json::{Value, json};

pub use error::CapiError;
pub use fetch::{FetchPlan, PlannedFile};
use providers::{BmoConfig, PROVIDERS};
use render::{CLUSTER_LABEL, Served, Workload};
use status::Progress;

const PROVIDERS_TIMEOUT: Duration = Duration::from_mins(10);
/// Inspection, provisioning and the RKE2 install of every host.
const PROVISION_TIMEOUT: Duration = Duration::from_hours(1);
const NODES_TIMEOUT: Duration = Duration::from_mins(15);
/// Deprovisioning (cleaning) of hosts.
const DELETE_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(10)
} else {
    Duration::from_mins(45)
};
const POLL: Duration = Duration::from_secs(10);

/// Annotation that makes a scale-down pick this Machine.
const DELETE_MACHINE: &str = "cluster.x-k8s.io/delete-machine";

/// Hosts and Machines in the management cluster, see [`Capi::observe`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Observed {
    pub hosts: Vec<status::HostView>,
    pub machines: Vec<status::MachineView>,
}

/// The Cluster API cluster of one kit and workspace.
#[derive(Debug)]
pub struct Capi {
    kit: kiti_api::v1alpha1::Kit,
    sources: Vec<PathBuf>,
    ws: Workspace,
    name: String,
    spec: CapiCluster,
    release: &'static Release,
}

impl Capi {
    pub fn for_kit(loaded: &LoadedKit) -> Result<Self, CapiError> {
        let Cluster::Capi(spec) = &loaded.kit.spec.cluster else {
            return Err(CapiError::NotThisProvider(
                loaded.kit.spec.cluster.provider_name(),
            ));
        };
        Ok(Self {
            kit: loaded.kit.clone(),
            sources: loaded.sources.clone(),
            ws: Workspace::new(&loaded.base_dir),
            name: loaded.kit.metadata.name.clone(),
            release: release(spec.version.as_deref())?,
            spec: spec.clone(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    fn metal3(&self) -> &Metal3 {
        let CapiInfrastructure::Metal3(m) = &self.spec.infrastructure;
        m
    }

    /// Namespace of the cluster's objects in the management cluster.
    fn namespace(&self) -> &str {
        &self.name
    }

    fn nodes(&self) -> &[Node] {
        &self.kit.spec.nodes
    }

    /// Image of the host-key reader pod: the release's `hardened-kubernetes`
    /// (kube-proxy runs it on every node, so it is already there), pinned
    /// by its index digest.
    fn reader_image(&self) -> String {
        reader_image(self.release)
    }

    /// The kit's proxy as a systemd drop-in for the nodes' RKE2 units.
    fn node_proxy(&self, access: &RegistryAccess) -> Result<Option<SecretString>, CapiError> {
        let loaded = LoadedKit {
            kit: self.kit.clone(),
            base_dir: self.ws.root().to_owned(),
            sources: self.sources.clone(),
        };
        let host = kiti_day0::Day0State::load(&self.ws.run_dir())?.map(|s| s.host_address);
        Ok(kiti_day0::resolve_proxy(&loaded, host, Some(&access.host))?
            .map(|p| kiti_day0::node_proxy_files(&p).systemd_dropin))
    }

    /// Login users of the nodes of role `r`, from their `ssh.user` and the
    /// public half of their `ssh.key` (read now, never stored).
    fn logins(&self, r: Role) -> Result<Vec<render::Login>, CapiError> {
        let mut keys = std::collections::BTreeMap::new();
        for n in self.nodes().iter().filter(|n| render::role(n) == r) {
            let Some(key) = n.ssh.as_ref().and_then(|s| s.key.as_ref()) else {
                tracing::warn!(node = %n.name, "no `ssh.key`: the node gets no login user");
                continue;
            };
            let private = key.resolve(self.ws.root())?;
            let public = public_key(&private).map_err(|reason| CapiError::LoginKey {
                node: n.name.clone(),
                reason,
            })?;
            keys.insert(n.name.clone(), public);
        }
        Ok(render::logins(self.nodes(), r, |n| {
            keys.get(&n.name).cloned()
        }))
    }

    /// Workload admin kubeconfig (`.kiti/run/kubeconfig`).
    fn kubeconfig(&self) -> PathBuf {
        kiti_nodes::kubeconfig::path(&self.ws)
    }

    /// Workspace of the management cluster, below `.kiti/run/capi/`.
    fn mgmt_dir(&self) -> PathBuf {
        self.ws.run_dir().join("capi")
    }

    /// The management KIND cluster, through kiti-kind: a kit of its own
    /// (`<kit>-mgmt`, one node) rooted in [`Self::mgmt_dir`].
    fn mgmt(&self) -> Result<Kind, CapiError> {
        let mut kit = self.kit.clone();
        kit.metadata.name = format!("{}-mgmt", self.name);
        kit.spec.nodes.clear();
        kit.spec.cluster = Cluster::Kind(KindCluster {
            version: None,
            control_planes: 1,
            workers: 0,
            network: ClusterNetwork {
                pod_cidr: "10.244.0.0/16".into(),
                service_cidr: "10.96.0.0/16".into(),
            },
            port_mappings: Vec::new(),
            kubelet: std::collections::BTreeMap::default(),
            feature_gates: std::collections::BTreeMap::default(),
            runtime_config: std::collections::BTreeMap::default(),
            node_labels: std::collections::BTreeMap::default(),
            extra_mounts: Vec::new(),
            kubeadm_config_patches: Vec::new(),
            containerd_config_patches: Vec::new(),
        });
        let loaded = LoadedKit {
            kit,
            base_dir: self.mgmt_dir(),
            sources: self.sources.clone(),
        };
        Ok(Kind::for_kit(&loaded)?)
    }

    fn inventory(&self) -> Result<Inventory, CapiError> {
        Ok(Inventory::new(&format!("capi-{}", self.name))?)
    }

    /// Ironic, answering DHCP only for the kit's machines.
    fn ironic(&self) -> Ironic {
        Ironic::new(&self.ws, &self.metal3().provisioning)
            .with_macs(self.nodes().iter().filter_map(|n| n.mac.clone()))
    }

    /// What the management cluster holds for this kit right now: its hosts
    /// and Machines (read-only). `None` when there is no management cluster.
    pub async fn observe(&self) -> Result<Option<Observed>, CapiError> {
        let Some(kube) = self.existing_mgmt().await? else {
            return Ok(None);
        };
        let ns = self.namespace();
        let hosts = list(
            &kube,
            "metal3.io/v1alpha1",
            "BareMetalHost",
            ns,
            &format!("{CLUSTER_LABEL}={}", self.name),
        )
        .await?;
        let machines = list(
            &kube,
            "cluster.x-k8s.io/v1beta2",
            "Machine",
            ns,
            &format!("cluster.x-k8s.io/cluster-name={}", self.name),
        )
        .await?;
        Ok(Some(Observed {
            hosts: hosts.iter().map(status::host_view).collect(),
            machines: machines.iter().map(status::machine_view).collect(),
        }))
    }

    /// The kit's own management cluster (`spec.cluster.management`), when
    /// set: reached through its kubeconfig, never created or deleted.
    async fn external_mgmt(&self) -> Result<Option<KubeClient>, CapiError> {
        let Some(m) = &self.spec.management else {
            return Ok(None);
        };
        let yaml = m.kubeconfig.resolve(self.ws.root())?;
        Ok(Some(
            KubeClient::from_kubeconfig_yaml(yaml.expose_secret(), m.context.as_deref()).await?,
        ))
    }

    /// The management cluster's client when it exists, without creating it.
    async fn existing_mgmt(&self) -> Result<Option<KubeClient>, CapiError> {
        if self.spec.management.is_some() {
            return self.external_mgmt().await;
        }
        let kc = self.mgmt()?.kubeconfig();
        if !kc.exists() {
            return Ok(None);
        }
        Ok(Some(KubeClient::from_kubeconfig_file(&kc, None).await?))
    }

    /// Bring the cluster to the kit: management cluster, providers, Ironic,
    /// a host per node and the machines. With `only` non-empty, the cluster
    /// must exist and only those nodes are added.
    pub async fn build(
        &self,
        access: &RegistryAccess,
        only: &[String],
    ) -> Result<ClusterReport, CapiError> {
        for n in self.nodes() {
            for (field, missing) in [("mac", n.mac.is_none()), ("bmc", n.bmc.is_none())] {
                if missing {
                    return Err(CapiError::NodeField {
                        node: n.name.clone(),
                        field,
                    });
                }
            }
        }
        if !self
            .nodes()
            .iter()
            .any(|n| render::role(n) == Role::ControlPlane)
        {
            return Err(CapiError::NoControlPlane);
        }
        if !only.is_empty() && self.existing_mgmt().await?.is_none() {
            return Err(CapiError::NoCluster(self.name.clone()));
        }

        // Management cluster: the kit's own, or a local KIND cluster.
        let (kube, mut changed) = if let Some(kube) = self.external_mgmt().await? {
            (kube, false)
        } else {
            let mgmt = self.mgmt()?.build(access).await?;
            let kube = KubeClient::from_kubeconfig_file(&mgmt.kubeconfig, None).await?;
            (kube, mgmt.outcome == BuildOutcome::Created)
        };

        // Before anything (Ironic's DHCP list included) follows the kit.
        self.check_only_grows(&kube, only).await?;

        // Ironic and what it serves.
        let ironic = self
            .ironic()
            .with_unfinished(self.unfinished_hosts(&kube).await?);
        let endpoint = ironic.up(access).await?;
        let served = self.publish(&ironic).await?;

        // Providers, every image mirrored first.
        let bmo = BmoConfig {
            api: endpoint.api.clone(),
            deploy_kernel: endpoint.deploy_kernel.clone(),
            deploy_ramdisk: endpoint.deploy_ramdisk.clone(),
        };
        let mut sets = Vec::new();
        for p in PROVIDERS {
            let text = p.fetch(&self.ws, &access.downloader_options()).await?;
            sets.push(providers::prepare(p, &text, &bmo)?);
        }
        let mut images: BTreeSet<String> = sets.iter().flat_map(|s| providers::images(s)).collect();
        images.extend(self.release.images(self.spec.cni));
        images.insert(providers::KUBE_VIP_IMAGE.to_owned());
        images.insert(self.reader_image());
        tracing::info!(
            count = images.len(),
            "mirroring Cluster API and RKE2 images"
        );
        let client = kiti_day0::oci_client(access)?;
        kiti_day0::mirror_images(&client, access, &images).await?;
        changed |= self.install_providers(&kube, sets, &endpoint).await?;

        // Hosts and workload.
        let existing = self.existing_hosts(&kube).await?;
        let cluster_ref = self.object("cluster.x-k8s.io/v1beta2", "Cluster", &self.name);
        let created = kube.get(&cluster_ref).await?.is_none();
        if created && !only.is_empty() {
            return Err(CapiError::NoCluster(self.name.clone()));
        }
        let present = self.built(only, &existing);
        let mut objects = Vec::new();
        for n in &present {
            let bmc = n.bmc.as_ref().expect("checked above");
            let password = bmc.password.resolve(self.ws.root())?;
            objects.extend(render::host(
                &self.name,
                self.namespace(),
                n,
                self.metal3(),
                &password,
            ));
        }
        let (control_planes, workers) = render::replicas(present.iter().copied());
        if control_planes.is_multiple_of(2) {
            return Err(CapiError::EvenControlPlanes(control_planes));
        }
        let http_ca = String::from_utf8_lossy(&endpoint.ca_pem).into_owned();
        let w = Workload {
            name: &self.name,
            namespace: self.namespace(),
            spec: &self.spec,
            metal3: self.metal3(),
            version: self.release.version,
            image: served.image,
            tarball: served.tarball,
            install_sh: served.install_sh,
            http_ca_pem: &http_ca,
            registry: access,
            ntp: &self.kit.spec.host.ntp,
            control_planes,
            workers,
            kubelet_args: self.kit.spec.extensions.kubelet_args(),
            disabled_charts: self.kit.spec.services.rke2_disabled_charts(),
            label_sync_prefixes: render::label_sync_prefixes(self.nodes()),
            proxy_dropin: self.node_proxy(access)?,
            cp_logins: self.logins(Role::ControlPlane)?,
            worker_logins: self.logins(Role::Worker)?,
        };
        objects.extend(render::cluster(&w));
        changed |= self.apply_workload(&kube, objects).await?;

        // Readiness.
        let names: BTreeSet<String> = present.iter().map(|n| n.name.clone()).collect();
        self.wait_machines(&kube, &names).await?;
        let workload = self.store_kubeconfig(&kube).await?;
        self.wait_nodes(&workload, &names).await?;
        label_nodes(&workload, &present).await?;
        let pinned: Vec<&str> = present
            .iter()
            .filter(|n| n.ssh.as_ref().is_none_or(|s| s.host_key.is_none()))
            .map(|n| n.name.as_str())
            .collect();
        hostkeys::pin(&workload, self.ws.root(), &pinned, &self.reader_image()).await?;

        let first_cp = self
            .nodes()
            .iter()
            .find(|n| render::role(n) == Role::ControlPlane)
            .map(|n| n.name.clone());
        let nodes = self
            .nodes()
            .iter()
            .map(|n| NodeReport {
                name: n.name.clone(),
                roles: n.roles.iter().copied().collect(),
                action: if !names.contains(&n.name) {
                    NodeAction::Skipped
                } else if existing.contains(&n.name) {
                    NodeAction::Unchanged
                } else if created && Some(&n.name) == first_cp.as_ref() {
                    NodeAction::Initialized
                } else {
                    NodeAction::Joined
                },
            })
            .collect();
        Ok(ClusterReport {
            cluster: self.name.clone(),
            provider: "capi".into(),
            outcome: if created {
                ClusterOutcome::Created
            } else if changed {
                ClusterOutcome::Changed
            } else {
                ClusterOutcome::Unchanged
            },
            version: self.release.version.to_owned(),
            kubeconfig: Some(self.kubeconfig()),
            nodes,
        })
    }

    /// Download (verified) and publish the OS image and the RKE2 artifacts
    /// on Ironic's HTTP server.
    async fn publish(&self, ironic: &Ironic) -> Result<ServedFiles, CapiError> {
        let m3 = self.metal3();
        let download = kiti_day0::download_options(&self.kit, self.ws.root())?;
        let downloader = Downloader::new(download.clone())?;
        let digest: Digest = m3.image.checksum.parse()?;
        let image = Cache::new(self.ws.cache_dir())
            .get_or_fetch(&downloader, &m3.image.url, &digest)
            .await?;
        let image_name = file_name(&m3.image.url);
        let (tarball, tar_digest) = self
            .release
            .tarball(&self.ws, Arch::Amd64, &download)
            .await?;
        let install = providers::install_sh(&self.ws, &download).await?;
        let rke2 = self.release.version.replace('+', "-");
        let (url, sha256) = ironic
            .publish_raw(&image, digest.hex(), &format!("os-{image_name}"))
            .await?;
        let mut out = vec![Served { url, sha256 }];
        for (path, sha, name) in [
            (
                &tarball,
                tar_digest.hex().to_owned(),
                format!("rke2-{rke2}.linux-amd64.tar.gz"),
            ),
            (
                &install,
                providers::INSTALL_SH.1.to_owned(),
                "rke2-install.sh".into(),
            ),
        ] {
            let url = ironic.publish(path, &sha, &name).await?;
            out.push(Served { url, sha256: sha });
        }
        let mut it = out.into_iter();
        Ok(ServedFiles {
            image: it.next().expect("three files"),
            tarball: it.next().expect("three files"),
            install_sh: it.next().expect("three files"),
        })
    }

    /// Apply the providers (cert-manager first) and wait for their
    /// controllers. Returns whether anything changed.
    async fn install_providers(
        &self,
        kube: &KubeClient,
        mut sets: Vec<Vec<Value>>,
        endpoint: &IronicEndpoint,
    ) -> Result<bool, CapiError> {
        let bmo_ns = sets
            .last()
            .and_then(|s| providers::namespace_of(s))
            .ok_or_else(|| CapiError::Manifest {
                provider: providers::BMO,
                reason: "no Namespace".into(),
            })?;
        sets.last_mut()
            .expect("BMO is last")
            .extend(providers::bmo_secrets(
                &bmo_ns,
                &endpoint.username,
                endpoint.password.expose_secret(),
                &endpoint.ca_pem,
            ));
        let mut changed = false;
        let rest: Vec<Value> = sets.split_off(1).into_iter().flatten().collect();
        for (what, objects) in [
            ("cert-manager", sets.remove(0)),
            ("Cluster API providers", rest),
        ] {
            let deployments = providers::deployments(&objects);
            tracing::info!(what, "applying");
            let opts = ApplyOptions::default();
            let results = retry(|| kube.apply(to_dynamic(&objects), &opts)).await?;
            changed |= any_change(&results);
            kube.wait_ready(&deployments, &WaitOptions::with_timeout(PROVIDERS_TIMEOUT))
                .await?;
        }
        Ok(changed)
    }

    /// Apply the cluster's namespace and `objects` as an inventory set
    /// (webhooks may need a moment after their controllers are ready).
    /// Returns whether anything changed.
    async fn apply_workload(
        &self,
        kube: &KubeClient,
        mut objects: Vec<Value>,
    ) -> Result<bool, CapiError> {
        let inv = self.inventory()?;
        // A namespace that is not this set's stays out of it: `remove` would
        // delete it with everything others have in it.
        let namespace = self.namespace();
        match kube.namespace_owner(namespace).await? {
            NamespaceOwner::Set(set) if set == inv.name() => {
                objects.insert(0, render::namespace(namespace));
            }
            NamespaceOwner::Nobody => objects.insert(0, render::namespace(namespace)),
            _ => tracing::warn!(
                namespace,
                "the namespace exists already: used, but not removed with the cluster"
            ),
        }
        let opts = ApplySetOptions::default();
        let report = retry(|| kube.apply_set(&inv, to_dynamic(&objects), &opts)).await?;
        Ok(any_change(&report.applied))
    }

    fn object(&self, api_version: &str, kind: &str, name: &str) -> ObjectRef {
        ObjectRef::new(api_version, kind, Some(self.namespace()), name)
    }

    /// Kit nodes whose host exists in the management cluster.
    async fn existing_hosts(&self, kube: &KubeClient) -> Result<BTreeSet<String>, CapiError> {
        let hosts = list(
            kube,
            "metal3.io/v1alpha1",
            "BareMetalHost",
            self.namespace(),
            &format!("{CLUSTER_LABEL}={}", self.name),
        )
        .await?;
        Ok(hosts
            .iter()
            .filter_map(|h| h.pointer("/metadata/name").and_then(Value::as_str))
            .map(str::to_owned)
            .collect())
    }

    /// The existing hosts, all of them listed by the kit. Replicas are
    /// counted from the kit, so with an unlisted host Cluster API would
    /// have to pick a Machine to delete, and could pick a wanted one.
    async fn kit_hosts(&self, kube: &KubeClient) -> Result<BTreeSet<String>, CapiError> {
        let existing = self.existing_hosts(kube).await?;
        let hosts = unlisted(&existing, self.nodes());
        if hosts.is_empty() {
            Ok(existing)
        } else {
            Err(CapiError::UnlistedHosts { hosts })
        }
    }

    /// Hosts Ironic works on for the Bare Metal Operator, which enrolls the
    /// others again by itself when Ironic lost them.
    async fn unfinished_hosts(&self, kube: &KubeClient) -> Result<Vec<String>, CapiError> {
        let hosts = list(
            kube,
            "metal3.io/v1alpha1",
            "BareMetalHost",
            self.namespace(),
            &format!("{CLUSTER_LABEL}={}", self.name),
        )
        .await?;
        Ok(hosts
            .iter()
            .map(status::host_view)
            .filter(status::HostView::busy)
            .map(|h| h.name)
            .collect())
    }

    /// The nodes a build with `only` covers: those it names (all, when
    /// empty) and those that exist.
    fn built(&self, only: &[String], existing: &BTreeSet<String>) -> Vec<&Node> {
        self.nodes()
            .iter()
            .filter(|n| only.is_empty() || only.contains(&n.name) || existing.contains(&n.name))
            .collect()
    }

    /// Refuse a build that would lower the replicas of any role: no Machine
    /// is marked, so Cluster API would pick the ones to delete.
    async fn check_only_grows(&self, kube: &KubeClient, only: &[String]) -> Result<(), CapiError> {
        let existing = self.kit_hosts(kube).await?;
        for s in self.scales(kube, self.built(only, &existing)).await? {
            if s.target < s.live {
                return Err(CapiError::FewerNodes {
                    role: render::role_value(s.role),
                    live: s.live,
                    target: s.target,
                });
            }
        }
        Ok(())
    }

    /// What the cluster asks for and what `nodes` need, per role.
    async fn scales<'a>(
        &self,
        kube: &KubeClient,
        nodes: impl IntoIterator<Item = &'a Node>,
    ) -> Result<Vec<Scale>, CapiError> {
        let (cps, workers) = render::replicas(nodes);
        let mut scales = Vec::new();
        for (role, api_version, kind, name, target) in [
            (
                Role::ControlPlane,
                "controlplane.cluster.x-k8s.io/v1beta2",
                "RKE2ControlPlane",
                render::control_plane_name(&self.name),
                cps,
            ),
            (
                Role::Worker,
                "cluster.x-k8s.io/v1beta2",
                "MachineDeployment",
                render::workers_name(&self.name),
                workers,
            ),
        ] {
            let object = self.object(api_version, kind, &name);
            let live = match kube.get(&object).await? {
                None => 0,
                Some(o) => serde_json::to_value(o)
                    .unwrap_or_default()
                    .pointer("/spec/replicas")
                    .and_then(Value::as_u64)
                    .and_then(|r| usize::try_from(r).ok())
                    .ok_or_else(|| CapiError::Failed {
                        object: object.to_string(),
                        reason: "no `spec.replicas`".into(),
                    })?,
            };
            scales.push(Scale {
                role,
                object,
                live,
                target,
            });
        }
        Ok(scales)
    }

    /// Every Machine of the cluster.
    async fn machines(&self, kube: &KubeClient) -> Result<Vec<Value>, CapiError> {
        list(
            kube,
            "cluster.x-k8s.io/v1beta2",
            "Machine",
            self.namespace(),
            &format!("cluster.x-k8s.io/cluster-name={}", self.name),
        )
        .await
    }

    async fn wait_machines(
        &self,
        kube: &KubeClient,
        names: &BTreeSet<String>,
    ) -> Result<(), CapiError> {
        let ns = self.namespace();
        let hosts_sel = format!("{CLUSTER_LABEL}={}", self.name);
        let machines_sel = format!("cluster.x-k8s.io/cluster-name={}", self.name);
        poll("hosts and machines", PROVISION_TIMEOUT, || async {
            let hosts: Vec<Value> =
                list(kube, "metal3.io/v1alpha1", "BareMetalHost", ns, &hosts_sel)
                    .await?
                    .into_iter()
                    .filter(|h| {
                        h.pointer("/metadata/name")
                            .and_then(Value::as_str)
                            .is_some_and(|n| names.contains(n))
                    })
                    .collect();
            let machines = list(
                kube,
                "cluster.x-k8s.io/v1beta2",
                "Machine",
                ns,
                &machines_sel,
            )
            .await?;
            Ok(status::machines(&hosts, &machines, names.len()))
        })
        .await
    }

    /// Store the workload kubeconfig (server = the VIP) and connect to it.
    async fn store_kubeconfig(&self, kube: &KubeClient) -> Result<KubeClient, CapiError> {
        let data = kube
            .secret_data(
                self.namespace(),
                &format!("{}-kubeconfig", self.name),
                "value",
            )
            .await?;
        let server = match self.spec.control_plane_endpoint {
            std::net::IpAddr::V4(a) => format!("https://{a}:6443"),
            std::net::IpAddr::V6(a) => format!("https://[{a}]:6443"),
        };
        let text = kiti_nodes::kubeconfig::rewrite(data.expose_secret(), &server, &self.name)?;
        kiti_nodes::kubeconfig::store(&self.kubeconfig(), &text)?;
        Ok(KubeClient::from_kubeconfig_file(&self.kubeconfig(), None).await?)
    }

    async fn wait_nodes(
        &self,
        workload: &KubeClient,
        names: &BTreeSet<String>,
    ) -> Result<(), CapiError> {
        poll("workload nodes Ready", NODES_TIMEOUT, || async {
            let nodes = match list_all(workload, "v1", "Node").await {
                Ok(n) => n,
                Err(e) => return Ok(Progress::Pending(vec![format!("workload API: {e}")])),
            };
            Ok(status::nodes(&nodes, names))
        })
        .await
    }

    /// Remove `names` from the cluster: scale down with their Machines
    /// marked for deletion, then delete their hosts (deprovisioned by BMO).
    pub async fn remove_nodes(&self, names: &[String]) -> Result<ClusterReport, CapiError> {
        let kube = self
            .existing_mgmt()
            .await?
            .ok_or_else(|| CapiError::NoCluster(self.name.clone()))?;
        let existing = self.kit_hosts(&kube).await?;
        let present: Vec<&Node> = self
            .nodes()
            .iter()
            .filter(|n| existing.contains(&n.name))
            .collect();
        let removing: Vec<&Node> = present
            .iter()
            .copied()
            .filter(|n| names.contains(&n.name))
            .collect();
        let servers = present
            .iter()
            .filter(|n| render::role(n) == Role::ControlPlane)
            .count();
        let removing_servers = removing
            .iter()
            .filter(|n| render::role(n) == Role::ControlPlane)
            .count();
        check_quorum(servers, removing_servers)?;
        if (servers - removing_servers).is_multiple_of(2) {
            return Err(CapiError::EvenControlPlanes(servers - removing_servers));
        }

        let staying = present.iter().copied().filter(|n| !names.contains(&n.name));
        let scales = self.scales(&kube, staying).await?;
        let all = self.machines(&kube).await?;
        let mut going = Vec::new();
        let mut free = Vec::new();
        for n in &removing {
            let host = kube
                .get(&self.object("metal3.io/v1alpha1", "BareMetalHost", &n.name))
                .await?
                .map(|h| serde_json::to_value(h).unwrap_or_default())
                .unwrap_or_default();
            let failed = |reason: String| CapiError::Failed {
                object: format!("BareMetalHost {}", n.name),
                reason,
            };
            let Some(m3m) = status::metal3_machine_of(&host) else {
                if host["spec"]["consumerRef"].is_null() {
                    free.push(*n);
                    continue;
                }
                return Err(failed(
                    "in use, but not by a Metal3Machine (`spec.consumerRef`)".into(),
                ));
            };
            let machine = kube
                .get(&self.object(
                    "infrastructure.cluster.x-k8s.io/v1beta2",
                    "Metal3Machine",
                    m3m,
                ))
                .await?
                .and_then(|o| {
                    status::machine_owner(&serde_json::to_value(o).unwrap_or_default())
                        .and_then(|name| all.iter().find(|m| status::name(m) == name))
                })
                .ok_or_else(|| {
                    failed(format!(
                        "still used by Metal3Machine {m3m}, which has no Machine; try again once the host is released"
                    ))
                })?;
            going.push((render::role(n), machine));
        }
        // Nothing listed is in the cluster: leave replicas alone.
        if !removing.is_empty() {
            // Without a Machine and with replicas already down, only the host
            // is left of an interrupted removal.
            if let Some(n) = free.iter().find(|n| is_awaited(&scales, &going, n)) {
                return Err(CapiError::Failed {
                    object: format!("BareMetalHost {}", n.name),
                    reason: "not used by a Machine yet; wait for `kiti cluster build` to finish; if it never gets one, see \"A machine that never gets a host\" in doc/clusters.md"
                        .into(),
                });
            }
            check_scale_down(&scales, &going, &all)?;
            let machines: Vec<ObjectRef> = going
                .iter()
                .map(|(_, m)| self.object("cluster.x-k8s.io/v1beta2", "Machine", status::name(m)))
                .collect();
            for r in &machines {
                merge_patch(
                    &kube,
                    r,
                    json!({"metadata": {"annotations": {DELETE_MACHINE: "kiti"}}}),
                )
                .await?;
            }
            for s in scales.iter().filter(|s| s.live > s.target) {
                merge_patch(&kube, &s.object, json!({"spec": {"replicas": s.target}})).await?;
            }
            tracing::info!(nodes = ?names, "waiting for the machines to go");
            kube.wait_deleted(&machines, &WaitOptions::with_timeout(DELETE_TIMEOUT))
                .await?;
            let hosts: Vec<ObjectRef> = removing
                .iter()
                .flat_map(|n| render::host_object_names(&n.name))
                .map(|(v, k, name)| self.object(v, k, &name))
                .collect();
            kube.delete(hosts, &delete_options()).await?;
            let gone: Vec<&str> = removing.iter().map(|n| n.name.as_str()).collect();
            hostkeys::unpin(self.ws.root(), &gone)?;
        }

        let gone: BTreeSet<&str> = removing.iter().map(|n| n.name.as_str()).collect();
        Ok(ClusterReport {
            cluster: self.name.clone(),
            provider: "capi".into(),
            outcome: if gone.is_empty() {
                ClusterOutcome::Unchanged
            } else {
                ClusterOutcome::Changed
            },
            version: self.release.version.to_owned(),
            kubeconfig: Some(self.kubeconfig()),
            nodes: self
                .nodes()
                .iter()
                .map(|n| NodeReport {
                    name: n.name.clone(),
                    roles: n.roles.iter().copied().collect(),
                    action: if gone.contains(n.name.as_str()) {
                        NodeAction::Removed
                    } else {
                        NodeAction::Skipped
                    },
                })
                .collect(),
        })
    }

    /// Delete the whole cluster: the `Cluster` (machines deprovisioned),
    /// the hosts and the rest of kiti's objects, Ironic, the management
    /// cluster (unless it is the kit's own, `spec.cluster.management`) and
    /// the workload kubeconfig. Idempotent.
    pub async fn remove(&self) -> Result<ClusterReport, CapiError> {
        let mut existed = false;
        if let Some(kube) = self.existing_mgmt().await? {
            let cluster = self.object("cluster.x-k8s.io/v1beta2", "Cluster", &self.name);
            existed |= kube.get(&cluster).await?.is_some();
            tracing::info!(cluster = %self.name, "deleting the cluster; hosts are deprovisioned");
            kube.delete(vec![cluster], &delete_options()).await?;
            existed |= !kube
                .delete_set(&self.inventory()?, &delete_options())
                .await?
                .is_empty();
        }
        self.ironic().down().await?;
        // An external management cluster is never deleted.
        if self.spec.management.is_none() {
            // Not fatal: a cached `kind` needs no download.
            let download = kiti_day0::download_options(&self.kit, self.ws.root())
                .inspect_err(|e| tracing::warn!(error = %e, "the kit's proxy is not used"))
                .unwrap_or_default();
            existed |= self.mgmt()?.remove(&download).await?;
        }
        let all: Vec<&str> = self.nodes().iter().map(|n| n.name.as_str()).collect();
        hostkeys::unpin(self.ws.root(), &all)?;
        for p in [self.kubeconfig(), self.mgmt_dir()] {
            let res = if p.is_dir() {
                std::fs::remove_dir_all(&p)
            } else {
                std::fs::remove_file(&p)
            };
            match res {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error::io(&p)(e));
                }
                _ => {}
            }
        }
        Ok(ClusterReport {
            cluster: self.name.clone(),
            provider: "capi".into(),
            outcome: if existed {
                ClusterOutcome::Removed
            } else {
                ClusterOutcome::Unchanged
            },
            version: String::new(),
            kubeconfig: None,
            nodes: self
                .nodes()
                .iter()
                .map(|n| NodeReport {
                    name: n.name.clone(),
                    roles: n.roles.iter().copied().collect(),
                    action: if existed {
                        NodeAction::Removed
                    } else {
                        NodeAction::Skipped
                    },
                })
                .collect(),
        })
    }
}

#[derive(Debug)]
struct ServedFiles {
    image: Served,
    tarball: Served,
    install_sh: Served,
}

/// The release for `spec.cluster.version` (`None`: the newest).
pub fn release(version: Option<&str>) -> Result<&'static Release, CapiError> {
    match version {
        None => Ok(&RELEASES[0]),
        Some(v) => {
            RELEASES
                .iter()
                .find(|r| r.version == v)
                .ok_or_else(|| CapiError::UnsupportedVersion {
                    requested: v.to_owned(),
                    supported: RELEASES
                        .iter()
                        .map(|r| r.version)
                        .collect::<Vec<_>>()
                        .join(", "),
                })
        }
    }
}

/// Index digests (both architectures) of each pinned release's
/// `hardened-kubernetes` image, from Docker Hub. RKE2 itself pulls its
/// images by tag through the Day-0 registry, which mirrors them with
/// their index; kiti's own pod names the digest.
const READER_DIGESTS: &[(&str, &str)] = &[
    (
        "v1.35.12+rke2r1",
        "sha256:fe5eb428486c7aacf7ad070e60ec99cb844d734c57d712106f318a7291da7c32",
    ),
    (
        "v1.34.13+rke2r1",
        "sha256:2fe113fd0f0e42ec45c383076a5a7d0c861823bbc2663cdb357061a6c0a9b51a",
    ),
];

fn reader_image(release: &Release) -> String {
    let image = release
        .image("docker.io/rancher/hardened-kubernetes:")
        .expect("every RKE2 release lists hardened-kubernetes");
    let digest = READER_DIGESTS
        .iter()
        .find(|(v, _)| *v == release.version)
        .map(|(_, d)| *d)
        .expect("every RKE2 release has a reader digest");
    format!("{image}@{digest}")
}

/// The replicas of one role.
#[derive(Debug)]
struct Scale {
    role: Role,
    /// The `RKE2ControlPlane` or `MachineDeployment`.
    object: ObjectRef,
    /// What it asks for; 0 when it does not exist.
    live: usize,
    /// What the kit's nodes need.
    target: usize,
}

fn is_marked(machine: &Value) -> bool {
    !machine["metadata"]["annotations"][DELETE_MACHINE].is_null()
}

fn is_deleting(machine: &Value) -> bool {
    !machine["metadata"]["deletionTimestamp"].is_null()
}

/// Whether a host without a Machine may still get one: its role has more
/// replicas to give up than the Machines `going` account for.
fn is_awaited(scales: &[Scale], going: &[(Role, &Value)], host: &Node) -> bool {
    let role = render::role(host);
    let leaving = going
        .iter()
        .filter(|(r, m)| *r == role && !is_deleting(m))
        .count();
    scales
        .iter()
        .any(|s| s.role == role && s.live.saturating_sub(s.target) > leaving)
}

/// Whether scaling to the targets deletes exactly the Machines `going`:
/// every role goes down by as many as are marked now (or not at all, when
/// an earlier run did that), and no other Machine of `all` is marked.
fn check_scale_down(
    scales: &[Scale],
    going: &[(Role, &Value)],
    all: &[Value],
) -> Result<(), CapiError> {
    if let Some(m) = all.iter().find(|m| {
        is_marked(m)
            && !going
                .iter()
                .any(|(_, g)| status::name(g) == status::name(m))
    }) {
        return Err(CapiError::MarkedMachine {
            machine: status::name(m).to_owned(),
            node: status::machine_view(m).node.unwrap_or_else(|| "?".into()),
        });
    }
    for s in scales {
        // Those being deleted no longer count as replicas.
        let left: Vec<&Value> = going
            .iter()
            .filter(|(r, m)| *r == s.role && !is_deleting(m))
            .map(|(_, m)| *m)
            .collect();
        let down = s.live.saturating_sub(s.target);
        let resumed = down == 0 && left.iter().all(|m| is_marked(m));
        if down != left.len() && !resumed {
            return Err(CapiError::ScaleDown {
                role: render::role_value(s.role),
                live: s.live,
                target: s.target,
                marked: left.len(),
            });
        }
    }
    Ok(())
}

/// Hosts in `existing` that are not among `nodes`.
fn unlisted(existing: &BTreeSet<String>, nodes: &[Node]) -> Vec<String> {
    existing
        .iter()
        .filter(|h| !nodes.iter().any(|n| n.name == **h))
        .cloned()
        .collect()
}

/// Removing control-plane nodes: never the last one; several at once must
/// leave a majority of the current etcd members.
fn check_quorum(servers: usize, removing: usize) -> Result<(), CapiError> {
    if removing > 0 && removing >= servers {
        return Err(CapiError::LastControlPlane { servers, removing });
    }
    if removing > 1 && servers - removing < servers / 2 + 1 {
        return Err(CapiError::Quorum { servers, removing });
    }
    Ok(())
}

/// Last path segment of `url`, restricted to `[A-Za-z0-9._-]`.
fn file_name(url: &url::Url) -> String {
    let last = url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .filter(|s| !s.is_empty())
        .unwrap_or("os-image");
    last.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// Whether applying created or changed anything (each change is logged).
fn any_change(results: &[kiti_kube::ApplyResult]) -> bool {
    let mut changed = false;
    for r in results {
        if matches!(r.action, ApplyAction::Created | ApplyAction::Configured) {
            tracing::info!(object = %r.object, action = ?r.action, "applied");
            changed = true;
        }
    }
    changed
}

fn delete_options() -> DeleteOptions {
    DeleteOptions {
        propagation: Propagation::Background,
        wait: WaitOptions::with_timeout(DELETE_TIMEOUT),
        ..DeleteOptions::default()
    }
}

fn to_dynamic(objects: &[Value]) -> Vec<DynamicObject> {
    objects
        .iter()
        .map(|o| {
            serde_json::from_value(o.clone()).expect("rendered objects are Kubernetes objects")
        })
        .collect()
}

/// Retry `f` a few times: admission webhooks answer a moment after their
/// controllers report ready.
async fn retry<T, F, Fut>(mut f: F) -> Result<T, kiti_kube::KubeError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, kiti_kube::KubeError>>,
{
    let mut attempt = 0;
    loop {
        match f().await {
            Ok(v) => return Ok(v),
            Err(e) if attempt < 11 => {
                attempt += 1;
                tracing::debug!(error = %e, attempt, "apply failed, retrying");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

/// Poll `check` until done, failed or `timeout`.
async fn poll<F, Fut>(what: &str, timeout: Duration, mut check: F) -> Result<(), CapiError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Progress, CapiError>>,
{
    let deadline = tokio::time::Instant::now() + timeout;
    let mut last = Vec::new();
    loop {
        match check().await {
            Ok(Progress::Done) => return Ok(()),
            Ok(Progress::Failed { object, reason }) => {
                return Err(CapiError::Failed { object, reason });
            }
            Ok(Progress::Pending(p)) => {
                if p != last {
                    tracing::info!(what, pending = %p.join("; "), "waiting");
                }
                last = p;
            }
            Err(e) => {
                tracing::debug!(what, error = %e, "poll failed");
                last = vec![e.to_string()];
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(CapiError::Timeout {
                what: what.to_owned(),
                after: timeout,
                pending: last
                    .iter()
                    .map(|l| format!("  - {l}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            });
        }
        tokio::time::sleep(POLL).await;
    }
}

async fn api(
    kube: &KubeClient,
    api_version: &str,
    kind: &str,
    namespace: Option<&str>,
) -> Result<Option<Api<DynamicObject>>, CapiError> {
    let gvk = ObjectRef::new(api_version, kind, namespace, "-").gvk();
    let resolved = match kube.resolve(&gvk).await {
        Ok(r) => r,
        Err(kiti_kube::KubeError::UnknownKind { .. }) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    Ok(Some(match namespace {
        Some(ns) => Api::namespaced_with(kube.client().clone(), ns, &resolved.resource),
        None => Api::all_with(kube.client().clone(), &resolved.resource),
    }))
}

/// Objects of a kind in `namespace` matching `selector` (none when the
/// kind is not installed).
async fn list(
    kube: &KubeClient,
    api_version: &str,
    kind: &str,
    namespace: &str,
    selector: &str,
) -> Result<Vec<Value>, CapiError> {
    let Some(api) = api(kube, api_version, kind, Some(namespace)).await? else {
        return Ok(Vec::new());
    };
    let items = api
        .list(&ListParams::default().labels(selector))
        .await
        .map_err(|source| CapiError::KubeApi {
            op: "list",
            target: kind.to_owned(),
            source,
        })?;
    Ok(items
        .items
        .into_iter()
        .map(|o| serde_json::to_value(o).unwrap_or_default())
        .collect())
}

async fn list_all(
    kube: &KubeClient,
    api_version: &str,
    kind: &str,
) -> Result<Vec<Value>, CapiError> {
    let Some(api) = api(kube, api_version, kind, None).await? else {
        return Ok(Vec::new());
    };
    let items = api
        .list(&ListParams::default())
        .await
        .map_err(|source| CapiError::KubeApi {
            op: "list",
            target: kind.to_owned(),
            source,
        })?;
    Ok(items
        .items
        .into_iter()
        .map(|o| {
            let mut v = serde_json::to_value(o).unwrap_or_default();
            v["kind"] = json!(kind);
            v
        })
        .collect())
}

/// JSON merge patch (for fields kiti's apply does not own: annotations on
/// controller-made objects, replicas while scaling down).
async fn merge_patch(kube: &KubeClient, r: &ObjectRef, patch: Value) -> Result<(), CapiError> {
    let api = api(kube, &r.api_version(), &r.kind, r.namespace.as_deref())
        .await?
        .ok_or_else(|| CapiError::Failed {
            object: r.to_string(),
            reason: "kind not installed".into(),
        })?;
    api.patch(&r.name, &PatchParams::default(), &Patch::Merge(&patch))
        .await
        .map_err(|source| CapiError::KubeApi {
            op: "patch",
            target: r.to_string(),
            source,
        })?;
    Ok(())
}

/// `ssh-<type> AAAA…` (no comment) of an unencrypted OpenSSH or PEM
/// private key.
fn public_key(private: &SecretString) -> Result<String, String> {
    let key = russh::keys::decode_secret_key(private.expose_secret(), None).map_err(|e| {
        format!("cannot read the private key (encrypted keys are not supported): {e}")
    })?;
    let mut public = key.public_key().clone();
    public.set_comment("");
    public.to_openssh().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use crate::mock::Mgmt;

    use super::*;

    #[tokio::test]
    async fn removing_a_node_deletes_its_machine_and_host() {
        let m = Mgmt::start(&["w-1", "w-2", "w-3"]).await;
        let kit = m.capi(&["w-1", "w-2", "w-3"]);
        let r = kit.remove_nodes(&["w-2".into()]).await.unwrap();
        assert_eq!(r.outcome, ClusterOutcome::Changed);
        assert_eq!(m.workers(), 2);
        assert!(!m.has("machines/w-2") && !m.has("baremetalhosts/w-2"));
        assert!(m.has("machines/w-1") && m.has("machines/w-3"));
    }

    #[tokio::test]
    async fn build_never_lowers_a_role() {
        let m = Mgmt::start(&["w-1", "w-2", "w-3"]).await;
        let mut kit = m.capi(&["w-1", "w-2", "w-3", "w-4"]);
        let kube = kit.existing_mgmt().await.unwrap().unwrap();
        // One more worker, also when only that one is asked for.
        kit.check_only_grows(&kube, &[]).await.unwrap();
        kit.check_only_grows(&kube, &["w-4".into()]).await.unwrap();
        // The same names, but two workers became control planes.
        for n in &mut kit.kit.spec.nodes {
            if n.name == "w-2" || n.name == "w-3" {
                n.roles = [Role::ControlPlane].into();
            }
        }
        let e = kit.check_only_grows(&kube, &[]).await.unwrap_err();
        assert!(
            matches!(
                e,
                CapiError::FewerNodes {
                    role: "worker",
                    live: 3,
                    target: 2
                }
            ),
            "{e}"
        );
    }

    #[tokio::test]
    async fn a_scale_down_takes_only_marked_machines() {
        let m = Mgmt::start(&["w-1", "w-2", "w-3"]).await;
        let kit = m.capi(&["w-1", "w-2", "w-3"]);
        // w-2's host was deleted by hand: its Machine is still there.
        let host = m
            .objects
            .lock()
            .unwrap()
            .remove("baremetalhosts/w-2")
            .unwrap();
        let e = kit.remove_nodes(&["w-3".into()]).await.unwrap_err();
        assert!(matches!(e, CapiError::ScaleDown { .. }), "{e}");
        assert_eq!(m.workers(), 3);
        m.put("baremetalhosts", "w-2", host);

        // `remove --node w-2` stopped between the mark and the scale.
        m.put(
            "machines",
            "w-2",
            json!({"metadata": {"annotations": {DELETE_MACHINE: "kiti"}}}),
        );
        let e = kit.remove_nodes(&["w-3".into()]).await.unwrap_err();
        assert!(matches!(e, CapiError::MarkedMachine { .. }), "{e}");
        assert_eq!(m.workers(), 3);
        // Finished first, the other can go.
        kit.remove_nodes(&["w-2".into()]).await.unwrap();
        kit.remove_nodes(&["w-3".into()]).await.unwrap();
        assert!(m.has("machines/w-1"));
        assert_eq!(m.workers(), 1);
    }

    #[test]
    fn a_resumed_scale_down_changes_no_replicas() {
        let scale = |live, target| {
            [Scale {
                role: Role::Worker,
                object: ObjectRef::new("cluster.x-k8s.io/v1beta2", "MachineDeployment", None, "x"),
                live,
                target,
            }]
        };
        let fresh = json!({"metadata": {"name": "a"}});
        let marked = json!({"metadata": {"name": "a", "annotations": {DELETE_MACHINE: "kiti"}}});
        let deleting =
            json!({"metadata": {"name": "a", "deletionTimestamp": "2026-01-01T00:00:00Z"}});
        let check = |live, target, m: &Value| {
            check_scale_down(&scale(live, target), &[(Role::Worker, m)], &[]).is_ok()
        };
        assert!(check(3, 2, &fresh) && check(3, 2, &marked));
        assert!(check(2, 2, &marked) && check(2, 2, &deleting));
        // Its replica is not given up, or was given up for another.
        assert!(!check(2, 2, &fresh));
        // Cluster API wants to replace the one being deleted.
        assert!(!check(3, 2, &deleting));
        assert!(!check(4, 2, &fresh));
    }

    #[tokio::test]
    async fn an_interrupted_removal_is_finished() {
        let m = Mgmt::start(&["w-1", "w-2", "w-3"]).await;
        let kit = m.capi(&["w-1", "w-2", "w-3"]);
        // Scaled down, the Machine is gone, then kiti was stopped.
        m.objects.lock().unwrap().remove("machines/w-2");
        m.put("baremetalhosts", "w-2", json!({"spec": {}}));
        m.scale_to(2);
        // Another node cannot go first: its replica would not be given up.
        let e = kit.remove_nodes(&["w-3".into()]).await.unwrap_err();
        assert!(matches!(e, CapiError::ScaleDown { .. }), "{e}");
        let r = kit.remove_nodes(&["w-2".into()]).await.unwrap();
        assert_eq!(r.outcome, ClusterOutcome::Changed);
        assert!(!m.has("baremetalhosts/w-2"));
        assert!(m.has("machines/w-1") && m.has("machines/w-3"));
        assert_eq!(m.workers(), 2);
    }

    #[tokio::test]
    async fn a_host_still_waiting_for_its_machine_is_kept() {
        let m = Mgmt::start(&["w-1", "w-2"]).await;
        let kit = m.capi(&["w-1", "w-2"]);
        // Two workers wanted, w-2 not picked yet.
        m.objects.lock().unwrap().remove("machines/w-2");
        m.put("baremetalhosts", "w-2", json!({"spec": {}}));
        let e = kit.remove_nodes(&["w-2".into()]).await.unwrap_err();
        assert!(e.to_string().contains("not used by a Machine yet"), "{e}");
        assert!(m.has("baremetalhosts/w-2"));
        assert_eq!(m.workers(), 2);
    }

    #[tokio::test]
    async fn a_host_used_by_something_else_is_kept() {
        let m = Mgmt::start(&["w-1", "w-2"]).await;
        let kit = m.capi(&["w-1", "w-2"]);
        m.objects.lock().unwrap().remove("machines/w-2");
        m.put(
            "baremetalhosts",
            "w-2",
            json!({"spec": {"consumerRef": {"kind": "Other", "name": "x"}}}),
        );
        m.scale_to(1);
        let e = kit.remove_nodes(&["w-2".into()]).await.unwrap_err();
        assert!(e.to_string().contains("in use"), "{e}");
        assert!(m.has("baremetalhosts/w-2"));
    }

    #[tokio::test]
    async fn a_host_without_cluster_objects_is_deleted() {
        let m = Mgmt::start(&["w-1", "w-2"]).await;
        let kit = m.capi(&["w-1", "w-2"]);
        // The build stopped after the hosts, before the cluster's objects.
        m.objects
            .lock()
            .unwrap()
            .retain(|k, _| k.starts_with("baremetalhosts/"));
        m.put("baremetalhosts", "w-2", json!({"spec": {}}));
        kit.remove_nodes(&["w-2".into()]).await.unwrap();
        assert!(!m.has("baremetalhosts/w-2") && m.has("baremetalhosts/w-1"));
    }

    #[tokio::test]
    async fn a_host_the_kit_no_longer_lists_stops_a_scale_down() {
        let m = Mgmt::start(&["w-1", "w-2", "w-3"]).await;
        // w-2 was deleted from the kit file instead of being removed.
        let kit = m.capi(&["w-1", "w-3"]);
        let r = kit.remove_nodes(&["w-1".into()]).await;
        assert!(m.has("machines/w-2") && m.has("machines/w-3"));
        assert_eq!(m.workers(), 3);
        let e = r.unwrap_err();
        assert!(e.to_string().contains("w-2"), "{e}");
        let help = miette::Diagnostic::help(&e).unwrap().to_string();
        assert!(help.contains("`kiti cluster remove --node w-2`"), "{help}");
        // `build` stops at the same check.
        let kube = kit.existing_mgmt().await.unwrap().unwrap();
        assert!(matches!(
            kit.check_only_grows(&kube, &[]).await,
            Err(CapiError::UnlistedHosts { .. })
        ));

        // The advice works: listed again, removed, then deleted for good.
        let listed = m.capi(&["w-1", "w-2", "w-3"]);
        listed.remove_nodes(&["w-2".into()]).await.unwrap();
        assert!(m.has("machines/w-1") && m.has("machines/w-3"));
        kit.check_only_grows(&kube, &[]).await.unwrap();
    }

    #[test]
    fn every_release_has_the_host_key_reader_image() {
        for r in RELEASES {
            let image = reader_image(r);
            let (tag, digest) = image.split_once('@').unwrap();
            assert!(
                r.images(kiti_api::v1alpha1::Rke2Cni::None).contains(tag),
                "{image}"
            );
            assert!(
                digest.starts_with("sha256:") && digest.len() == 71,
                "{image}"
            );
        }
        assert_eq!(READER_DIGESTS.len(), RELEASES.len());
    }

    #[test]
    fn login_public_key() {
        use russh::keys::ssh_key::{LineEnding, PrivateKey, private::Ed25519Keypair};
        let mut key = PrivateKey::from(Ed25519Keypair::from_seed(&[7; 32]));
        key.set_comment("test@local");
        let pem = key.to_openssh(LineEnding::LF).unwrap().to_string();
        let public = public_key(&pem.into()).unwrap();
        let mut want = key.public_key().clone();
        want.set_comment("");
        assert_eq!(public, want.to_openssh().unwrap());
        assert!(public.starts_with("ssh-ed25519 AAAA"), "{public}");
        assert!(!public.contains("test@local"), "comment dropped");
        assert!(public_key(&"not a key".to_owned().into()).is_err());
    }

    #[test]
    fn quorum() {
        assert!(check_quorum(1, 0).is_ok());
        assert!(matches!(
            check_quorum(1, 1),
            Err(CapiError::LastControlPlane { .. })
        ));
        assert!(check_quorum(3, 1).is_ok());
        assert!(check_quorum(5, 2).is_ok());
        assert!(matches!(check_quorum(3, 2), Err(CapiError::Quorum { .. })));
        assert!(matches!(
            check_quorum(2, 2),
            Err(CapiError::LastControlPlane { .. })
        ));
    }

    #[test]
    fn release_lookup() {
        assert_eq!(release(None).unwrap().version, RELEASES[0].version);
        assert!(release(Some("v1.34.13+rke2r1")).is_ok());
        assert!(matches!(
            release(Some("v1.34.1")),
            Err(CapiError::UnsupportedVersion { .. })
        ));
    }

    #[test]
    fn file_names() {
        let u = |s: &str| s.parse::<url::Url>().unwrap();
        assert_eq!(file_name(&u("https://x/a/noble.img?x=1")), "noble.img");
        assert_eq!(file_name(&u("https://x/")), "os-image");
        assert_eq!(file_name(&u("https://x/a%20b+c.qcow2")), "a-20b-c.qcow2");
    }
}

#[cfg(test)]
mod send_check {
    fn assert_send<T: Send>(_: T) {}

    #[expect(dead_code, reason = "only needs to type-check")]
    fn futures_are_send(c: &super::Capi, a: &kiti_day0::RegistryAccess) {
        assert_send(c.build(a, &[]));
        assert_send(c.remove_nodes(&[]));
        assert_send(c.remove());
    }
}

/// The kit's labels of each node, merged into its workload Node right away
/// (CAPM3's label sync only copies prefixed labels, within a minute).
async fn label_nodes(workload: &KubeClient, nodes: &[&Node]) -> Result<(), CapiError> {
    let Some(api) = api(workload, "v1", "Node", None).await? else {
        return Ok(());
    };
    for n in nodes.iter().filter(|n| !n.labels.is_empty()) {
        let patch = serde_json::json!({"metadata": {"labels": n.labels}});
        api.patch(
            &n.name,
            &kube::api::PatchParams::default(),
            &kube::api::Patch::Merge(&patch),
        )
        .await
        .map_err(|source| CapiError::KubeApi {
            op: "label",
            target: format!("Node/{}", n.name),
            source,
        })?;
    }
    Ok(())
}

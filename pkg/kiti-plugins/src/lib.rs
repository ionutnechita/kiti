// SPDX-License-Identifier: Apache-2.0
//! Plugins shipped with kiti.
//!
//! | Name | Does |
//! |---|---|
//! | `core.echo` | returns its input (wiring and debugging) |
//! | `core.assert` | fails unless `that` is true |
//! | `core.exec` | runs a local command (argv, no shell) |
//! | `core.download` | fetches a file into the cache, verified by digest |
//! | `core.extract` | unpacks a tar(.gz) archive safely |
//! | `day0.init` | prepares the Day-0 host (PKI, local registry) |
//! | `day0.deinit` | stops what `day0.init` started (optionally purges) |
//! | `os.provision` | installs the OS on bare-metal nodes (PXE) |
//! | `os.deprovision` | undeploys and forgets bare-metal nodes |
//! | `cluster.build` | creates or verifies the kit's cluster (or, with `downloadOnly`, only caches its artifacts) |
//! | `cluster.join` | installs and joins named nodes |
//! | `cluster.remove` | deletes the cluster or named nodes |
//! | `cluster.kubeconfig` | exports the cluster's admin kubeconfig |
//! | `image.import` | pushes archives and local Docker/Podman images into the Day-0 registry |
//! | `pki.list` | lists the workspace certificates |
//! | `pki.rotate` | takes one certificate rotation step |
//! | `catalog.pin` | pins a Helm chart by digest for a catalog entry |
//! | `service.build` | mirrors the services' charts and images |
//! | `service.deploy` | installs the kit's services |
//! | `service.remove` | uninstalls one service |
//! | `service.list` | catalog, selection and installed services |
//! | `executor.run` | runs an executor spec on the kit's hosts |
//!
//! Paths: inputs that name existing files (`archive`, `spec`, `files`)
//! resolve against the workflow's directory; places kiti creates (`dest`,
//! `export`) resolve against the workspace root.
//!
//! [`pki`] and [`image`] also hold the operations the CLI runs.

mod cluster;
mod core;
mod day0;
mod error;
mod executor;
pub mod image;
mod os;
pub mod pki;
/// Connecting a kit's nodes (re-exported for the CLI).
pub mod inventory {
    pub use kiti_nodes::{InventoryError, UnknownHosts, connect, ssh_config};
}
mod service;

pub use error::OpsError;
use kiti_plugin::{Registry, RegistryError};

type Register = fn(&mut Registry) -> Result<(), RegistryError>;

/// Run `step` (which may mirror images from registries not seen before),
/// then point the cluster's nodes at the new registries
/// ([`kiti_cluster::sync_registry_mirrors`]). Updating the nodes is best
/// effort: a failure is a warning, as the step itself succeeded.
pub async fn with_node_mirrors<T, E>(
    loaded: &kiti_config::LoadedKit,
    step: impl Future<Output = Result<T, E>>,
) -> Result<T, E> {
    let before = kiti_cluster::mirrored_registries(loaded);
    let out = step.await?;
    let opts = kiti_cluster::Options::default();
    if let Err(e) = kiti_cluster::sync_registry_mirrors(loaded, &before, opts).await {
        tracing::warn!(
            error = %kiti_core::redact::redact(&e.to_string()),
            "could not point the nodes at the newly mirrored registries; run `kiti cluster build` again"
        );
    }
    Ok(out)
}

/// A registry with every built-in plugin.
pub fn builtin() -> Registry {
    let mut r = Registry::new();
    let all: [Register; 22] = [
        |r| r.register_typed(core::Echo),
        |r| r.register_typed(core::Assert),
        |r| r.register_typed(core::Exec),
        |r| r.register_typed(core::Download),
        |r| r.register_typed(core::Extract),
        |r| r.register_typed(day0::Init),
        |r| r.register_typed(day0::Deinit),
        |r| r.register_typed(os::Provision),
        |r| r.register_typed(os::Deprovision),
        |r| r.register_typed(cluster::Build),
        |r| r.register_typed(cluster::Join),
        |r| r.register_typed(cluster::Remove),
        |r| r.register_typed(cluster::Kubeconfig),
        |r| r.register_typed(image::Import),
        |r| r.register_typed(pki::List),
        |r| r.register_typed(pki::Rotate),
        |r| r.register_typed(service::Pin),
        |r| r.register_typed(service::Build),
        |r| r.register_typed(service::Deploy),
        |r| r.register_typed(service::Remove),
        |r| r.register_typed(service::List),
        |r| r.register_typed(executor::Run),
    ];
    for f in all {
        f(&mut r).expect("built-in plugin names are valid and unique");
    }
    r
}

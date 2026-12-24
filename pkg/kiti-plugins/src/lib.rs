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
//! | `os.provision` | installs the OS on bare-metal nodes (PXE) |
//! | `cluster.build` | creates or verifies the kit's cluster |
//! | `service.build` | mirrors the services' charts and images |
//! | `service.deploy` | installs the kit's services |
//! | `executor.run` | runs an executor spec on the kit's hosts |
//!
//! Paths: inputs that name existing files (`archive`, `spec`) resolve
//! against the workflow's directory; places kiti creates (`dest`) resolve
//! against the workspace root.

mod cluster;
mod core;
mod day0;
mod executor;
mod os;
/// Connecting a kit's nodes (re-exported for the CLI).
pub mod inventory {
    pub use kiti_nodes::{InventoryError, UnknownHosts, connect, ssh_config};
}
mod service;

use kiti_plugin::{Registry, RegistryError};

type Register = fn(&mut Registry) -> Result<(), RegistryError>;

/// A registry with every built-in plugin.
pub fn builtin() -> Registry {
    let mut r = Registry::new();
    let all: [Register; 11] = [
        |r| r.register_typed(core::Echo),
        |r| r.register_typed(core::Assert),
        |r| r.register_typed(core::Exec),
        |r| r.register_typed(core::Download),
        |r| r.register_typed(core::Extract),
        |r| r.register_typed(day0::Init),
        |r| r.register_typed(os::Provision),
        |r| r.register_typed(cluster::Build),
        |r| r.register_typed(service::Build),
        |r| r.register_typed(service::Deploy),
        |r| r.register_typed(executor::Run),
    ];
    for f in all {
        f(&mut r).expect("built-in plugin names are valid and unique");
    }
    r
}

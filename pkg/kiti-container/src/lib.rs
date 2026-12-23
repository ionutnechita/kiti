// SPDX-License-Identifier: Apache-2.0
//! Host container management for kiti's own infrastructure containers
//! (local registry, network-boot services, …).
//!
//! - [`Runtime::connect`] finds Docker or Podman (both speak the Docker
//!   Engine API) and reports which one answered.
//! - [`ContainerSpec`] describes a container with secure defaults: read-only
//!   root filesystem, all capabilities dropped, `no-new-privileges`, ports
//!   bound to loopback, read-only bind mounts.
//! - [`Runtime::ensure_running`] is idempotent: every container carries a
//!   hash of its spec in a label, and is recreated only when that changes.
//!
//! ```no_run
//! use std::time::Duration;
//! use kiti_container::{ContainerSpec, Healthcheck, PortMapping, PullPolicy, Runtime,
//!     RuntimePreference};
//!
//! # async fn run() -> Result<(), kiti_container::ContainerError> {
//! let rt = Runtime::connect(RuntimePreference::Auto).await?;
//! let image = "docker.io/library/registry:2";
//! rt.ensure_image(image, PullPolicy::IfNotPresent, None).await?;
//! let spec = ContainerSpec::new("kiti-registry", image, "my-workspace")
//!     .publish(PortMapping::tcp(5000, 5000))
//!     .tmpfs("/tmp")
//!     .healthcheck(Healthcheck::cmd(["wget", "-q", "-O-", "http://127.0.0.1:5000/v2/"]));
//! rt.ensure_running(&spec).await?;
//! rt.wait_healthy(spec.name(), Duration::from_secs(60)).await?;
//! # Ok(())
//! # }
//! ```

mod error;
mod reference;
mod runtime;
mod spec;

pub use error::ContainerError;
pub use runtime::{
    ContainerState, ContainerStatus, EnsureOutcome, HealthStatus, ManagedContainer, PullPolicy,
    RecreateReason, RegistryAuth, Runtime, RuntimeKind, RuntimePreference,
};
pub use spec::{
    BindMount, ContainerSpec, DEFAULT_TMPFS_OPTIONS, Healthcheck, LABEL_MANAGED, LABEL_SPEC_HASH,
    LABEL_WORKSPACE, Network, PortMapping, Protocol, RESERVED_LABEL_PREFIX, Relabel, RestartPolicy,
};

/// Secret type accepted by [`RegistryAuth`].
pub use secrecy::SecretString;

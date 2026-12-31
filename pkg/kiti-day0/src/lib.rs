// SPDX-License-Identifier: Apache-2.0
//! Day-0 host lifecycle.
//!
//! [`init`] prepares the host a kit is deployed from: workspace state
//! directory, PKI (root CA and the registry certificate) and the local
//! registry (zot or Harbor), verified end to end over TLS with authentication.
//! [`deinit`] removes what `init` started. Both are idempotent.

mod access;
mod containerd;
mod error;
mod files;
mod host_image;
mod import;
mod init;
mod mirror;
mod netaddr;
mod pki;
mod proxy;
mod started;
mod state;
mod trivy;

pub use access::{
    RegistryAccess, Upstream, download_options, existing_registry_access, registry_access,
    upstream_credentials,
};
pub use containerd::{
    CERTS_D, MIRRORED_REGISTRIES_FILE, MIRRORED_UPSTREAMS, MirroredUpstream, containerd_hosts,
    forget_node_registries,
};
pub use error::Day0Error;
pub use files::{FILES_PREFIX, pull_artifact, push_artifact};
pub use host_image::{HostImageSource, ensure_host_image};
pub use import::{ImportOptions, ImportedImage, import_archives};
pub use init::{
    DeinitOptions, DeinitReport, InitOptions, InitReport, RegistryReport, deinit, deinit_with,
    harbor_for, init, registry_container_name, registry_data_dir, registry_service_dir,
    remaining_state,
};
pub use mirror::{MirroredImage, mirror_images, oci_client};
pub use netaddr::{
    ADDED_ADDRESS_FILE, AddedAddress, ensure_provisioning_address, remove_added_address,
};
pub use pki::{ca_options, key_algorithm, read_pair, workspace_ca};
pub use proxy::{
    NodeProxyFiles, no_proxy_list, node_proxy_files, proxy_config, proxy_env, resolve_proxy,
};
pub use started::{StartedWith, restart_pending};
pub use state::{DAY0_STATE_FILE, Day0State};

/// Compile-time check: the lifecycle futures can run on a multi-threaded
/// runtime (`tokio::spawn`).
#[cfg(test)]
mod send_check {
    fn assert_send<T: Send>(_: T) {}

    #[expect(dead_code, reason = "only needs to type-check")]
    fn futures_are_send(l: &kiti_config::LoadedKit) {
        assert_send(super::init(l, &super::InitOptions::default()));
        assert_send(super::deinit(l, false));
    }
}

// SPDX-License-Identifier: Apache-2.0
use std::path::PathBuf;

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
#[non_exhaustive]
pub enum Day0Error {
    #[error("the Day-0 host is not initialised in this workspace")]
    #[diagnostic(code(kiti::day0::not_initialized), help("run `kiti init` first"))]
    NotInitialized,

    #[error("refusing to purge: the workspace still records {0}")]
    #[diagnostic(
        code(kiti::day0::state_remains),
        help(
            "remove them first with the commands shown, or pass `--force` to purge anyway (their kubeconfigs, tokens and keys are lost)"
        )
    )]
    StateRemains(String),

    #[error("I/O error on `{}`", path.display())]
    #[diagnostic(code(kiti::day0::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("cannot determine the Day-0 host address")]
    #[diagnostic(code(kiti::day0::address), help("set `spec.host.address` in the kit"))]
    Address(#[source] std::io::Error),

    #[error("registry backend `{0}` is not supported yet")]
    #[diagnostic(
        code(kiti::day0::unsupported),
        help("use `backend: zot`, `backend: harbor` or `backend: external`")
    )]
    Unsupported(&'static str),

    #[error("image `{0}` is not pinned by digest")]
    #[diagnostic(code(kiti::day0::host_image_unpinned))]
    HostImageUnpinned(String),

    #[error("image `{image}` has no manifest for {platform}")]
    #[diagnostic(code(kiti::day0::host_image_platform))]
    HostImagePlatform { image: String, platform: String },

    #[error("no images for this architecture ({0})")]
    #[diagnostic(code(kiti::day0::host_image_arch))]
    HostImageArch(&'static str),

    #[error(
        "image `{image}` was loaded from the Day-0 registry, but the image store does not resolve it"
    )]
    #[diagnostic(
        code(kiti::day0::host_image_not_loaded),
        help(
            "the image store must keep manifest digests ({digest}); Docker with the containerd image store and Podman do"
        )
    )]
    HostImageNotLoaded { image: String, digest: String },

    #[error("no interface `{0}` on the Day-0 host")]
    #[diagnostic(
        code(kiti::day0::no_interface),
        help("create it (a bridge or NIC on the provisioning network) or fix `interface`")
    )]
    NoInterface(String),

    #[error("cannot {action} `{address}` on `{interface}`: {reason}")]
    #[diagnostic(
        code(kiti::day0::address_change),
        help("add the address yourself (`ip addr add <address>/<prefix> dev <interface>`)")
    )]
    AddressChange {
        action: &'static str,
        address: String,
        interface: String,
        reason: String,
    },

    #[error(transparent)]
    #[diagnostic(transparent)]
    Exec(#[from] kiti_exec::ExecError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Secret(#[from] kiti_core::SecretError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Pki(#[from] kiti_pki::PkiError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Container(#[from] kiti_container::ContainerError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Registry(#[from] kiti_registry::RegistryError),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Oci(#[from] kiti_oci::OciError),
}

pub(crate) fn io(path: &std::path::Path) -> impl FnOnce(std::io::Error) -> Day0Error + '_ {
    move |source| Day0Error::Io {
        path: path.to_owned(),
        source,
    }
}

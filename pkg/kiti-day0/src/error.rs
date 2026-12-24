// SPDX-License-Identifier: Apache-2.0
use std::path::PathBuf;

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
#[non_exhaustive]
pub enum Day0Error {
    #[error("the Day-0 host is not initialised in this workspace")]
    #[diagnostic(code(kiti::day0::not_initialized), help("run `kiti init` first"))]
    NotInitialized,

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

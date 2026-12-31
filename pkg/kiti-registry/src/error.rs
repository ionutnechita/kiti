// SPDX-License-Identifier: Apache-2.0
use std::path::PathBuf;

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
#[non_exhaustive]
pub enum RegistryError {
    #[error("I/O error on `{}`", path.display())]
    #[diagnostic(code(kiti::registry::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error(transparent)]
    #[diagnostic(transparent)]
    Secret(#[from] kiti_core::SecretError),

    #[error("cannot hash registry password")]
    #[diagnostic(code(kiti::registry::hash))]
    Hash(#[source] bcrypt::BcryptError),

    #[error("invalid registry CA certificate")]
    #[diagnostic(code(kiti::registry::ca))]
    Ca(#[source] reqwest::Error),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Exec(#[from] kiti_exec::ExecError),

    #[error("Harbor needs Docker, but the container runtime is {found}")]
    #[diagnostic(
        code(kiti::registry::harbor_runtime),
        help(
            "install Docker and set `spec.host.containerRuntime` to `docker` or `auto`, or use `backend: zot`, which also runs on Podman"
        )
    )]
    HarborRuntime { found: String },

    #[error("Harbor needs Docker Compose v2.24 or newer{}", found.as_ref().map(|v| format!(" (found {v})")).unwrap_or_default())]
    #[diagnostic(
        code(kiti::registry::compose),
        help("install the Docker Compose plugin; `docker compose version` must work")
    )]
    Compose { found: Option<String> },

    #[error(
        "the password in `spec.registry.password` cannot be Harbor's: it has white space at an end, ` #`, a control character or `$`, or starts with a quote"
    )]
    #[diagnostic(
        code(kiti::registry::harbor_password),
        help(
            "Harbor's settings pass through an env file that would change it; choose another, or leave `password` out to have one generated"
        )
    )]
    HarborPassword,

    #[error("Harbor project {project} is not ready after {waited:?}; waiting for: {pending}")]
    #[diagnostic(
        code(kiti::registry::harbor_not_ready),
        help(
            "inspect the services with `docker compose -p {project} ps` and `docker compose -p {project} logs`"
        )
    )]
    HarborNotReady {
        project: String,
        waited: std::time::Duration,
        pending: String,
    },

    #[error("Harbor API: cannot {what}: {reason}")]
    #[diagnostic(
        code(kiti::registry::harbor_api),
        help("check that Harbor is up (`kiti init`) and that the admin password matches")
    )]
    HarborApi { what: String, reason: String },

    #[error("path `{}` {reason}", path.display())]
    #[diagnostic(code(kiti::registry::path), help("move the workspace to a plain path"))]
    Path { path: PathBuf, reason: &'static str },

    #[error("registry at {url} is not ready after {waited:?}: {last}")]
    #[diagnostic(
        code(kiti::registry::not_ready),
        help(
            "check the registry container logs (`docker logs <name>`) and that the port is free; a Harbor admin password changed after the first `kiti init` is not applied (see doc/configuration.md)"
        )
    )]
    NotReady {
        url: String,
        waited: std::time::Duration,
        last: String,
    },
}

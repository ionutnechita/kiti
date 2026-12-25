// SPDX-License-Identifier: Apache-2.0
use std::time::Duration;

/// Errors from the container runtime layer.
#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum ContainerError {
    #[error("no usable container runtime found; tried:\n{}", format_tried(tried))]
    #[diagnostic(
        code(kiti::container::no_runtime),
        help(
            "start Docker or Podman (for rootless Podman: `systemctl --user start podman.socket`) \
             or point DOCKER_HOST at a running daemon"
        )
    )]
    NoRuntime { tried: Vec<String> },

    #[error("container runtime request `{op}` on `{target}` failed")]
    #[diagnostic(code(kiti::container::api))]
    Api {
        op: &'static str,
        target: String,
        #[source]
        source: bollard::errors::Error,
    },

    #[error("invalid container spec `{name}`: {reason}")]
    #[diagnostic(code(kiti::container::invalid_spec))]
    InvalidSpec { name: String, reason: String },

    #[error("invalid image reference `{reference}`: {reason}")]
    #[diagnostic(code(kiti::container::invalid_reference))]
    InvalidReference {
        reference: String,
        reason: &'static str,
    },

    #[error("{kind} `{name}` not found")]
    #[diagnostic(code(kiti::container::not_found))]
    NotFound { kind: &'static str, name: String },

    #[error("container `{name}` is not managed by kiti workspace `{workspace}`")]
    #[diagnostic(
        code(kiti::container::not_managed),
        help("kiti never modifies containers it did not create; rename or remove it by hand")
    )]
    NotManaged { name: String, workspace: String },

    #[error("image `{image}` is not present locally")]
    #[diagnostic(
        code(kiti::container::image_missing),
        help("pull it first (`ensure_image`) or load it from the offline bundle")
    )]
    ImageMissing { image: String },

    #[error("pulling `{image}` failed: {message}")]
    #[diagnostic(code(kiti::container::pull))]
    Pull { image: String, message: String },

    #[error("pushing `{image}` failed: {message}")]
    #[diagnostic(code(kiti::container::push))]
    Push { image: String, message: String },

    #[error("cannot write the export of image `{image}` to `{}`", path.display())]
    #[diagnostic(code(kiti::container::export))]
    Export {
        image: String,
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("container `{name}` is unhealthy\n--- last log lines ---\n{logs}")]
    #[diagnostic(code(kiti::container::unhealthy))]
    Unhealthy { name: String, logs: String },

    #[error(
        "container `{name}` stopped (status {status}, exit code {exit_code:?})\n\
         --- last log lines ---\n{logs}"
    )]
    #[diagnostic(code(kiti::container::exited))]
    Exited {
        name: String,
        status: String,
        exit_code: Option<i64>,
        logs: String,
    },

    #[error(
        "container `{name}` not healthy after {timeout:?} (last status: {status})\n\
         --- last log lines ---\n{logs}"
    )]
    #[diagnostic(code(kiti::container::health_timeout))]
    HealthTimeout {
        name: String,
        timeout: Duration,
        status: String,
        logs: String,
    },
}

fn format_tried(tried: &[String]) -> String {
    tried
        .iter()
        .map(|t| format!("  - {t}"))
        .collect::<Vec<_>>()
        .join("\n")
}

impl ContainerError {
    pub(crate) fn api(
        op: &'static str,
        target: impl Into<String>,
        source: bollard::errors::Error,
    ) -> Self {
        Self::Api {
            op,
            target: target.into(),
            source,
        }
    }
}

/// `true` if the runtime answered HTTP 404.
pub(crate) fn is_not_found(e: &bollard::errors::Error) -> bool {
    matches!(
        e,
        bollard::errors::Error::DockerResponseServerError {
            status_code: 404,
            ..
        }
    )
}

/// `true` if the runtime answered HTTP 409 (conflict, e.g. already exists).
pub(crate) fn is_conflict(e: &bollard::errors::Error) -> bool {
    matches!(
        e,
        bollard::errors::Error::DockerResponseServerError {
            status_code: 409,
            ..
        }
    )
}

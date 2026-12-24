// SPDX-License-Identifier: Apache-2.0
//! Errors returned by chart loading and rendering.

use std::path::PathBuf;

use miette::Diagnostic;
use thiserror::Error;

/// A chart loading or rendering error. Messages follow Helm's wording.
#[derive(Debug, Error, Diagnostic)]
#[non_exhaustive]
pub enum Error {
    #[error("reading {}: {source}", path.display())]
    #[diagnostic(code(kiti::helm::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    /// The chart archive or directory is malformed or unsafe.
    #[error("{message}")]
    #[diagnostic(code(kiti::helm::load))]
    Load { message: String },

    /// `Chart.yaml` (or `requirements.yaml`) is missing or invalid.
    #[error("{message}")]
    #[diagnostic(code(kiti::helm::chart_yaml))]
    Metadata { message: String },

    /// A values file or values tree is invalid.
    #[error("{message}")]
    #[diagnostic(code(kiti::helm::values))]
    Values { message: String },

    /// Declared dependencies cannot be satisfied.
    #[error("{message}")]
    #[diagnostic(code(kiti::helm::dependency))]
    Dependency { message: String },

    /// Values do not satisfy a chart's `values.schema.json`.
    #[error(
        "values don't meet the specifications of the schema(s) in the following chart(s):\n{report}"
    )]
    #[diagnostic(code(kiti::helm::schema))]
    Schema { report: String },

    /// The cluster version does not satisfy the chart's `kubeVersion`.
    #[error(
        "chart requires kubeVersion: {required} which is incompatible with Kubernetes {actual}"
    )]
    #[diagnostic(code(kiti::helm::kube_version))]
    KubeVersion { required: String, actual: String },

    /// A template does not parse.
    #[error("parse error at ({location}): {message}")]
    #[diagnostic(code(kiti::helm::parse))]
    Parse {
        location: String,
        message: String,
        #[source]
        #[diagnostic_source]
        source: kiti_gotmpl::Error,
    },

    /// `fail` or `required` stopped rendering.
    #[error("execution error at ({location}): {message}")]
    #[diagnostic(code(kiti::helm::fail))]
    Fail {
        location: String,
        message: String,
        #[source]
        #[diagnostic_source]
        source: kiti_gotmpl::Error,
    },

    /// A template failed to execute.
    #[error(transparent)]
    #[diagnostic(transparent)]
    Template(kiti_gotmpl::Error),

    /// A rendered manifest is not valid YAML.
    #[error("YAML parse error on {source_path}: {message}")]
    #[diagnostic(code(kiti::helm::manifest))]
    Manifest {
        source_path: String,
        message: String,
    },
}

impl Error {
    pub(crate) fn load(message: impl Into<String>) -> Self {
        Self::Load {
            message: message.into(),
        }
    }

    pub(crate) fn metadata(message: impl Into<String>) -> Self {
        Self::Metadata {
            message: message.into(),
        }
    }

    pub(crate) fn values(message: impl Into<String>) -> Self {
        Self::Values {
            message: message.into(),
        }
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

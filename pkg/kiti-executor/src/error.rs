// SPDX-License-Identifier: Apache-2.0
use std::path::PathBuf;

/// Errors that prevent a run from starting. Failures while running are
/// recorded in the [`crate::Report`].
#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum ExecutorError {
    #[error("cannot read executor spec `{}`", path.display())]
    #[diagnostic(code(kiti::executor::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid executor spec `{}`: {message}", path.display())]
    #[diagnostic(code(kiti::executor::parse))]
    Parse { path: PathBuf, message: String },

    #[error("invalid executor spec: {0}")]
    #[diagnostic(code(kiti::executor::invalid))]
    Invalid(String),

    #[error("step `{step}`: {message}")]
    #[diagnostic(code(kiti::executor::selector))]
    Selector { step: String, message: String },
}

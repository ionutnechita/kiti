// SPDX-License-Identifier: Apache-2.0

use std::path::PathBuf;

use kiti_config::Finding;

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum WorkflowError {
    #[error("cannot read {path}")]
    #[diagnostic(code(kiti::workflow::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("{path}: {message}")]
    #[diagnostic(code(kiti::workflow::parse))]
    Parse { path: PathBuf, message: String },

    #[error("workflow is invalid:\n{}", list(.0))]
    #[diagnostic(
        code(kiti::workflow::invalid),
        help("fix the findings above; nothing was run")
    )]
    Invalid(Vec<Finding>),

    #[error("another run of workflow `{0}` is in progress in this workspace")]
    #[diagnostic(code(kiti::workflow::locked))]
    Locked(String),

    #[error("state file {path} is unreadable: {message}")]
    #[diagnostic(
        code(kiti::workflow::state),
        help("remove it or run with --fresh to start over")
    )]
    State { path: PathBuf, message: String },
}

fn list(findings: &[Finding]) -> String {
    findings
        .iter()
        .map(|f| format!("  {f}"))
        .collect::<Vec<_>>()
        .join("\n")
}

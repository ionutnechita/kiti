// SPDX-License-Identifier: Apache-2.0
use std::path::PathBuf;

use miette::{NamedSource, SourceSpan};

/// Errors that stop a kit from loading. Semantic problems in a kit that
/// loaded fine are reported as [`crate::Finding`]s instead.
#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum ConfigError {
    #[error("cannot read `{}`", path.display())]
    #[diagnostic(code(kiti::config::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error(transparent)]
    #[diagnostic(transparent)]
    Template(#[from] kiti_template::TemplateError),

    #[error("invalid YAML in `{}`: {message}", path.display())]
    #[diagnostic(code(kiti::config::yaml))]
    Yaml {
        path: PathBuf,
        message: String,
        #[source_code]
        src: NamedSource<String>,
        #[label("here")]
        span: Option<SourceSpan>,
    },

    #[error("`{}` is not a kiti kit: {message}", path.display())]
    #[diagnostic(
        code(kiti::config::header),
        help("every kit file starts with `apiVersion: kiti.dev/v1alpha1` and `kind: Kit`")
    )]
    Header { path: PathBuf, message: String },

    #[error("import cycle: {}", chain.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(" → "))]
    #[diagnostic(code(kiti::config::import_cycle))]
    ImportCycle { chain: Vec<PathBuf> },

    #[error("imports nested deeper than {max} levels at `{}`", path.display())]
    #[diagnostic(code(kiti::config::import_depth))]
    ImportDepth { path: PathBuf, max: usize },

    #[error("invalid kit at `{field}`: {message}")]
    #[diagnostic(
        code(kiti::config::schema),
        help("merged from: {}", sources.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")),
        url("https://github.com/ionutnechita/kiti/blob/main/doc/configuration.md")
    )]
    Schema {
        field: String,
        message: String,
        sources: Vec<PathBuf>,
    },
}

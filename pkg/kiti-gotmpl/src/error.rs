// SPDX-License-Identifier: Apache-2.0
//! Errors returned by the template engine.

use miette::{Diagnostic, NamedSource, SourceSpan};
use thiserror::Error;

/// A template parse or execution error.
///
/// `Display` renders Go-compatible messages, e.g.
/// `template: x.yaml:3:9: executing "x.yaml" at <.Values.a.b>: nil pointer
/// evaluating interface {}.b`.
#[derive(Debug, Error, Diagnostic)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    #[diagnostic(transparent)]
    Parse(Box<ParseError>),

    #[error(transparent)]
    #[diagnostic(transparent)]
    Exec(Box<ExecError>),

    #[error("template: no template {name:?} associated with template {parent:?}")]
    #[diagnostic(code(kiti::gotmpl::no_template))]
    NoTemplate { name: String, parent: String },
}

impl Error {
    /// The innermost `fail`/`required` message, if this error was raised by
    /// a function returning [`FuncError::Fail`].
    pub fn fail_message(&self) -> Option<&str> {
        match self {
            Self::Exec(e) => e.fail.as_deref(),
            _ => None,
        }
    }

    /// `name:line:col` of the outermost error location.
    pub fn location(&self) -> Option<String> {
        match self {
            Self::Exec(e) => Some(format!("{}:{}:{}", e.name, e.line, e.col)),
            Self::Parse(e) => Some(format!("{}:{}", e.name, e.line)),
            Self::NoTemplate { .. } => None,
        }
    }
}

/// A syntax error.
#[derive(Debug, Error, Diagnostic)]
#[error("template: {name}:{line}: {message}")]
#[diagnostic(code(kiti::gotmpl::parse))]
pub struct ParseError {
    /// Source name.
    pub name: String,
    /// 1-based line.
    pub line: usize,
    pub message: String,
    #[source_code]
    pub(crate) src: NamedSource<String>,
    #[label("here")]
    pub(crate) span: SourceSpan,
}

/// A runtime error, located at the action that failed.
#[derive(Debug, Error, Diagnostic)]
#[error("template: {name}:{line}:{col}: executing {template:?} at <{context}>: {message}")]
#[diagnostic(code(kiti::gotmpl::exec))]
pub struct ExecError {
    /// Source name of the tree being executed.
    pub name: String,
    /// Name of the template (or `define`) being executed.
    pub template: String,
    /// 1-based line.
    pub line: usize,
    /// 0-based byte column (as Go reports it).
    pub col: usize,
    /// The failing node, as source text.
    pub context: String,
    pub message: String,
    /// Message of a `fail`-style function error, propagated outward.
    pub fail: Option<String>,
    #[source_code]
    pub(crate) src: NamedSource<String>,
    #[label("here")]
    pub(crate) span: SourceSpan,
}

/// An error returned by a template function.
#[derive(Debug)]
#[non_exhaustive]
pub enum FuncError {
    /// An ordinary error; reported as `error calling NAME: MESSAGE`.
    Message(String),
    /// A deliberate failure (`fail`, `required`): the message is surfaced
    /// on its own by [`Error::fail_message`].
    Fail(String),
    /// A nested template error (from `include`/`tpl`-style functions).
    Template(Box<Error>),
    /// The arguments do not fit the function's signature (wrong count or
    /// type); reported without the `error calling` prefix, as Go's
    /// reflection-based call checks are.
    Args(String),
}

impl FuncError {
    pub fn msg(m: impl Into<String>) -> Self {
        Self::Message(m.into())
    }

    pub fn args(m: impl Into<String>) -> Self {
        Self::Args(m.into())
    }
}

impl From<String> for FuncError {
    fn from(s: String) -> Self {
        Self::Message(s)
    }
}

impl From<&str> for FuncError {
    fn from(s: &str) -> Self {
        Self::Message(s.into())
    }
}

impl From<Error> for FuncError {
    fn from(e: Error) -> Self {
        Self::Template(Box::new(e))
    }
}

/// Line (1-based) and column (0-based byte offset) of `pos` in `src`.
pub(crate) fn line_col(src: &str, pos: usize) -> (usize, usize) {
    let pos = pos.min(src.len());
    let before = &src[..pos];
    let line = 1 + before.matches('\n').count();
    let col = match before.rfind('\n') {
        Some(i) => pos - i - 1,
        None => pos,
    };
    (line, col)
}

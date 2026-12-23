// SPDX-License-Identifier: Apache-2.0
//! Templating for kiti configuration files.
//!
//! A thin, opinionated wrapper over minijinja:
//! - **strict undefined**: referencing a missing variable is an error, never
//!   an empty string;
//! - a small curated function set (no filesystem or network access);
//! - errors carry the source and span for precise diagnostics.
//!
//! Helm charts use Go templates and are rendered elsewhere; this engine is
//! only for kiti's own files.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use miette::{NamedSource, SourceSpan};
use minijinja::syntax::SyntaxConfig;
use minijinja::{AutoEscape, Environment, ErrorKind, UndefinedBehavior, Value};
use serde::Serialize;
use sha2::{Digest, Sha256};

/// Template rendering error with source location.
#[derive(Debug, thiserror::Error, miette::Diagnostic)]
#[error("template error in `{name}`: {message}")]
#[diagnostic(code(kiti::template))]
pub struct TemplateError {
    pub name: String,
    pub message: String,
    #[source_code]
    src: NamedSource<String>,
    #[label("here")]
    span: Option<SourceSpan>,
}

/// The template engine. Cheap to share; create once.
pub struct Engine {
    env: Environment<'static>,
}

impl fmt::Debug for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Engine").finish_non_exhaustive()
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine {
    pub fn new() -> Self {
        let mut env = Environment::new();
        env.set_undefined_behavior(UndefinedBehavior::Strict);
        // minijinja JSON-escapes `.yaml`/`.json` templates by default, which
        // double-quotes every interpolated string. Output is never HTML or
        // JSON-by-construction here; use `| tojson` to quote explicitly.
        env.set_auto_escape_callback(|_| AutoEscape::None);
        env.set_syntax(
            SyntaxConfig::builder()
                .trim_blocks(true)
                .lstrip_blocks(true)
                .keep_trailing_newline(true)
                .build()
                .expect("default delimiters are valid"),
        );
        env.add_function("env", env_fn);
        env.add_filter("to_yaml", to_yaml);
        env.add_filter("b64encode", b64encode);
        env.add_filter("b64decode", b64decode);
        env.add_filter("sha256", sha256);
        Self { env }
    }

    /// Render `source` (identified as `name` in errors) with `ctx`.
    pub fn render<S: Serialize>(
        &self,
        name: &str,
        source: &str,
        ctx: S,
    ) -> Result<String, TemplateError> {
        self.env
            .template_from_named_str(name, source)
            .and_then(|t| t.render(Value::from(minijinja::value::Serde(&ctx))))
            .map_err(|e| to_error(name, source, &e))
    }
}

impl Engine {
    /// Evaluate a minijinja expression (e.g. `node.labels.gpu == "true"`)
    /// to a boolean using Jinja truthiness.
    pub fn eval_bool<S: Serialize>(
        &self,
        name: &str,
        expr: &str,
        ctx: S,
    ) -> Result<bool, TemplateError> {
        self.env
            .compile_expression(expr)
            .and_then(|e| e.eval(Value::from(minijinja::value::Serde(&ctx))))
            .and_then(|v| {
                if v.is_undefined() {
                    Err(minijinja::Error::new(
                        ErrorKind::UndefinedError,
                        "expression evaluates to an undefined value",
                    ))
                } else {
                    Ok(v.is_true())
                }
            })
            .map_err(|e| to_error(name, expr, &e))
    }
}

impl Engine {
    /// Evaluate an expression and return its value as JSON, keeping its
    /// type (numbers stay numbers, lists stay lists). Undefined is an error.
    pub fn eval_value<S: Serialize>(
        &self,
        name: &str,
        expr: &str,
        ctx: S,
    ) -> Result<serde_json::Value, TemplateError> {
        let v = self
            .env
            .compile_expression(expr)
            .and_then(|e| e.eval(Value::from(minijinja::value::Serde(&ctx))))
            .map_err(|e| to_error(name, expr, &e))?;
        if v.is_undefined() {
            let e = minijinja::Error::new(ErrorKind::UndefinedError, "expression is undefined");
            return Err(to_error(name, expr, &e));
        }
        serde_json::to_value(&v).map_err(|e| {
            let e = minijinja::Error::new(ErrorKind::BadSerialization, e.to_string());
            to_error(name, expr, &e)
        })
    }
}

fn to_error(name: &str, source: &str, e: &minijinja::Error) -> TemplateError {
    let span = e
        .range()
        .map(|r| SourceSpan::from(r.start..r.end))
        .or_else(|| e.line().map(|l| line_span(source, l)));
    let message = match e.detail() {
        Some(d) => format!("{}: {d}", e.kind()),
        None => e.kind().to_string(),
    };
    TemplateError {
        name: name.to_owned(),
        message,
        src: NamedSource::new(name, source.to_owned()),
        span,
    }
}

/// Span covering 1-based line `line` of `src`.
fn line_span(src: &str, line: usize) -> SourceSpan {
    let start: usize = src
        .split_inclusive('\n')
        .take(line.saturating_sub(1))
        .map(str::len)
        .sum();
    let len = src[start.min(src.len())..]
        .find('\n')
        .unwrap_or(src.len() - start.min(src.len()));
    SourceSpan::from(start..start + len)
}

/// `env("NAME")` or `env("NAME", "default")`.
fn env_fn(name: &str, default: Option<String>) -> Result<String, minijinja::Error> {
    match (std::env::var(name), default) {
        (Ok(v), _) => Ok(v),
        (Err(_), Some(d)) => Ok(d),
        (Err(_), None) => Err(minijinja::Error::new(
            ErrorKind::InvalidOperation,
            format!("environment variable `{name}` is not set (use env(\"{name}\", default))"),
        )),
    }
}

fn to_yaml(v: &Value) -> Result<String, minijinja::Error> {
    serde_norway::to_string(v)
        .map(|s| s.trim_end().to_owned())
        .map_err(|e| minijinja::Error::new(ErrorKind::InvalidOperation, e.to_string()))
}

fn b64encode(s: &str) -> String {
    B64.encode(s)
}

fn b64decode(s: &str) -> Result<String, minijinja::Error> {
    let bytes = B64
        .decode(s.trim())
        .map_err(|e| minijinja::Error::new(ErrorKind::InvalidOperation, e.to_string()))?;
    String::from_utf8(bytes)
        .map_err(|e| minijinja::Error::new(ErrorKind::InvalidOperation, e.to_string()))
}

fn sha256(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .fold(String::with_capacity(64), |mut acc, b| {
            use fmt::Write;
            let _ = write!(acc, "{b:02x}");
            acc
        })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn ctx() -> BTreeMap<&'static str, Value> {
        BTreeMap::from([("name", Value::from("kiti")), ("n", Value::from(3))])
    }

    #[test]
    fn renders_variables_and_filters() {
        let e = Engine::new();
        assert_eq!(
            e.render("t", "{{ name }}-{{ n }}\n", ctx()).unwrap(),
            "kiti-3\n"
        );
        assert_eq!(
            e.render("t", "{{ name | b64encode }}", ctx()).unwrap(),
            "a2l0aQ=="
        );
        assert_eq!(
            e.render("t", "{{ 'a2l0aQ==' | b64decode }}", ctx())
                .unwrap(),
            "kiti"
        );
        assert_eq!(
            e.render("t", "{{ '' | sha256 }}", ctx()).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            e.render("t", "{{ {'a': 1} | to_yaml }}", ctx()).unwrap(),
            "a: 1"
        );
    }

    #[test]
    fn yaml_named_templates_are_not_escaped() {
        let e = Engine::new();
        assert_eq!(
            e.render("k.yaml", "p: \"{{ name }}\"", ctx()).unwrap(),
            "p: \"kiti\""
        );
    }

    #[test]
    fn undefined_is_an_error_with_location() {
        let e = Engine::new();
        let err = e
            .render("kit.yaml", "a: 1\nb: {{ nope }}\n", ctx())
            .unwrap_err();
        assert!(err.message.contains("undefined"), "{}", err.message);
        let span = err.span.unwrap();
        assert!(span.offset() >= 5, "span should be on line 2: {span:?}");
    }

    #[test]
    fn typed_values() {
        let e = Engine::new();
        assert_eq!(
            e.eval_value("v", "n + 1", ctx()).unwrap(),
            serde_json::json!(4)
        );
        assert_eq!(
            e.eval_value("v", "[name, n]", ctx()).unwrap(),
            serde_json::json!(["kiti", 3])
        );
        assert!(e.eval_value("v", "nope", ctx()).is_err());
    }

    #[test]
    fn expressions() {
        let e = Engine::new();
        assert!(e.eval_bool("w", "n > 2 and name == 'kiti'", ctx()).unwrap());
        assert!(!e.eval_bool("w", "n > 5", ctx()).unwrap());
        assert!(e.eval_bool("w", "missing", ctx()).is_err());
    }

    #[test]
    fn env_function_requires_default_when_unset() {
        let e = Engine::new();
        let src = "{{ env('KITI_TEST_SURELY_UNSET_77') }}";
        assert!(e.render("t", src, ctx()).is_err());
        let src = "{{ env('KITI_TEST_SURELY_UNSET_77', 'd') }}";
        assert_eq!(e.render("t", src, ctx()).unwrap(), "d");
    }
}

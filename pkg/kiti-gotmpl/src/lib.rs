// SPDX-License-Identifier: Apache-2.0
//! Go `text/template` with the sprig function library, for rendering Helm
//! charts natively.
//!
//! The engine follows Go's semantics closely enough that rendered output is
//! byte-identical: the lexer and parser mirror `text/template/parse`, the
//! executor mirrors `text/template/exec.go` (truthiness, `<no value>`,
//! `missingkey` modes, comparison rules), and values print through a port of
//! Go's `fmt` (see [`gofmt`]).
//!
//! ```
//! use kiti_gotmpl::{Templates, Value};
//!
//! let mut t = Templates::with_sprig();
//! t.parse("hello", r#"{{ .name | upper | quote }} has {{ len .items }} items"#).unwrap();
//! let data = Value::from_json(&serde_json::json!({"name": "kiti", "items": [1, 2]}));
//! assert_eq!(t.execute("hello", &data).unwrap(), r#""KITI" has 2 items"#);
//! ```
//!
//! Templates are parsed once into a [`Templates`] set (which is `Send +
//! Sync`) and executed many times. Custom functions are registered with
//! [`Templates::add_func`]; they receive a [`Ctx`] through which they can
//! execute other templates of the set or inline sources (this is how Helm's
//! `include` and `tpl` are built).
// Ports of Go's numeric and formatting code keep Go's short names.
#![allow(clippy::many_single_char_names)]

mod builtins;
mod error;
mod exec;
pub mod gofmt;
pub mod json;
mod lex;
pub mod nesting;
mod parse;
pub mod semver;
mod sprig;
mod value;

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

pub use error::{Error, ExecError, FuncError, ParseError};
pub use value::{Map, Object, Value};

use crate::parse::Tree;

/// What a missing map key evaluates to (Go's `missingkey` option).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MissingKey {
    /// An invalid value that prints as `<no value>` and propagates through
    /// further field accesses (Go's default).
    #[default]
    Invalid,
    /// The zero value (`nil`); further field access is an error. Helm's mode.
    Zero,
    /// An error.
    Error,
}

type FuncImpl = dyn Fn(&mut Ctx<'_>, &[Value]) -> Result<Value, FuncError> + Send + Sync;

/// A template function.
#[derive(Clone)]
pub struct Func(Arc<FuncImpl>);

impl fmt::Debug for Func {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Func")
    }
}

impl Func {
    pub fn new(
        f: impl Fn(&mut Ctx<'_>, &[Value]) -> Result<Value, FuncError> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(f))
    }
}

/// A set of named templates sharing functions and options (Go's
/// `*template.Template` with its associated templates).
#[derive(Clone)]
pub struct Templates {
    name: String,
    trees: HashMap<String, Arc<Tree>>,
    funcs: HashMap<String, Func>,
    missing_key: MissingKey,
    max_depth: usize,
}

impl fmt::Debug for Templates {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut names: Vec<_> = self.trees.keys().collect();
        names.sort();
        f.debug_struct("Templates")
            .field("name", &self.name)
            .field("templates", &names)
            .field("missing_key", &self.missing_key)
            .finish_non_exhaustive()
    }
}

impl Default for Templates {
    fn default() -> Self {
        Self::new()
    }
}

/// Default nesting limit for `template`/`include` calls.
pub const DEFAULT_MAX_DEPTH: usize = 200;

impl Templates {
    /// An empty set with Go's built-in functions only.
    pub fn new() -> Self {
        let mut t = Self {
            name: String::new(),
            trees: HashMap::new(),
            funcs: HashMap::new(),
            missing_key: MissingKey::default(),
            max_depth: DEFAULT_MAX_DEPTH,
        };
        builtins::register(&mut t);
        t
    }

    /// An empty set with the built-ins and the sprig library
    /// (`sprig.TxtFuncMap()`).
    pub fn with_sprig() -> Self {
        let mut t = Self::new();
        sprig::register(&mut t);
        t
    }

    /// Name of the set itself, used in "no template associated" errors.
    pub fn set_name(&mut self, name: impl Into<String>) {
        self.name = name.into();
    }

    pub fn set_missing_key(&mut self, mode: MissingKey) {
        self.missing_key = mode;
    }

    /// Limit for nested `template`/`include` execution.
    pub fn set_max_depth(&mut self, depth: usize) {
        self.max_depth = depth;
    }

    /// Register (or replace) a function. Must happen before parsing
    /// templates that use it.
    pub fn add_func(
        &mut self,
        name: impl Into<String>,
        f: impl Fn(&mut Ctx<'_>, &[Value]) -> Result<Value, FuncError> + Send + Sync + 'static,
    ) {
        self.funcs.insert(name.into(), Func::new(f));
    }

    /// Remove a function (e.g. sprig's `env`).
    pub fn remove_func(&mut self, name: &str) {
        self.funcs.remove(name);
    }

    pub fn has_func(&self, name: &str) -> bool {
        self.funcs.contains_key(name)
    }

    pub fn has_template(&self, name: &str) -> bool {
        self.trees.contains_key(name)
    }

    /// Names of all templates in the set, sorted.
    pub fn template_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.trees.keys().cloned().collect();
        v.sort();
        v
    }

    /// Parse `src` as template `name`, adding its `define`d templates to
    /// the set. A later definition replaces an earlier one unless it is
    /// empty (Go's association rules).
    pub fn parse(&mut self, name: &str, src: &str) -> Result<(), Error> {
        let trees = parse_trees(&self.funcs, name, src)?;
        add_trees(&mut self.trees, trees);
        Ok(())
    }

    /// Execute template `name` with `data` as dot.
    pub fn execute(&self, name: &str, data: &Value) -> Result<String, Error> {
        let scope = exec::Scope {
            trees: &self.trees,
            parent: None,
        };
        let env = exec::Env {
            set: self,
            scope: &scope,
        };
        let mut out = String::new();
        exec::execute(&env, name, data, &mut out, 0)?;
        Ok(out)
    }
}

pub(crate) fn parse_trees(
    funcs: &HashMap<String, Func>,
    name: &str,
    src: &str,
) -> Result<Vec<Arc<Tree>>, Error> {
    let has = |f: &str| funcs.contains_key(f);
    let shared: Arc<str> = Arc::from(src);
    match parse::parse(name, src, &has) {
        Ok(trees) => Ok(trees
            .into_iter()
            .map(|(tname, root)| {
                Arc::new(Tree {
                    name: tname,
                    parse_name: name.to_string(),
                    root,
                    src: shared.clone(),
                })
            })
            .collect()),
        Err(f) => {
            let (line, _) = error::line_col(src, f.pos);
            Err(Error::Parse(Box::new(ParseError {
                name: name.to_string(),
                line,
                message: f.msg,
                src: miette::NamedSource::new(name, src.to_string()),
                span: (f.pos.min(src.len()), 0).into(),
            })))
        }
    }
}

pub(crate) fn add_trees(set: &mut HashMap<String, Arc<Tree>>, trees: Vec<Arc<Tree>>) {
    for t in trees {
        if parse::is_empty_tree(&t.root) && set.contains_key(&t.name) {
            continue;
        }
        set.insert(t.name.clone(), t);
    }
}

/// Execution context handed to template functions.
pub struct Ctx<'a> {
    env: &'a exec::Env<'a>,
    depth: usize,
}

impl fmt::Debug for Ctx<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ctx")
            .field("depth", &self.depth)
            .finish_non_exhaustive()
    }
}

impl Ctx<'_> {
    /// Whether a template named `name` is visible.
    pub fn has_template(&self, name: &str) -> bool {
        self.env.scope.lookup(name).is_some()
    }

    /// Execute a template of the set (Go `ExecuteTemplate`), as `include`
    /// does.
    pub fn execute_template(&mut self, name: &str, data: &Value) -> Result<String, Error> {
        let mut out = String::new();
        exec::execute(self.env, name, data, &mut out, self.depth + 1)?;
        Ok(out)
    }

    /// Parse `src` as a template named `name` that can see (and override)
    /// the templates of the set, then execute it, as `tpl` does. Templates
    /// defined by `src` are only visible during this call.
    pub fn execute_source(&mut self, name: &str, src: &str, data: &Value) -> Result<String, Error> {
        let trees = parse_trees(&self.env.set.funcs, name, src)?;
        let mut local = HashMap::new();
        add_trees(&mut local, trees);
        let scope = exec::Scope {
            trees: &local,
            parent: Some(self.env.scope),
        };
        let env = exec::Env {
            set: self.env.set,
            scope: &scope,
        };
        let mut out = String::new();
        exec::execute(&env, name, data, &mut out, self.depth + 1)?;
        Ok(out)
    }

    /// The `missingkey` mode in effect.
    pub fn missing_key(&self) -> MissingKey {
        self.env.set.missing_key
    }
}

// SPDX-License-Identifier: Apache-2.0
//! Reading and checking workflow files.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use kiti_api::v1alpha1::{API_VERSION, Workflow};
use kiti_config::{Finding, Severity};
use kiti_plugin::{Plugin, Registry, external};

use crate::WorkflowError;
use crate::graph::{self, Graph};
use crate::render::is_template;

/// A parsed, validated workflow ready to run.
#[derive(Clone, Debug)]
pub struct LoadedWorkflow {
    pub workflow: Workflow,
    pub path: PathBuf,
    /// Directory of the workflow file; relative paths resolve here.
    pub base_dir: PathBuf,
    pub graph: Graph,
    /// Parallel groups in execution order (step indices).
    pub levels: Vec<Vec<usize>>,
}

impl LoadedWorkflow {
    pub fn name(&self) -> &str {
        &self.workflow.metadata.name
    }
}

/// Read and parse a workflow file (no semantic checks).
pub fn parse(path: &Path) -> Result<Workflow, WorkflowError> {
    let text = std::fs::read_to_string(path).map_err(|source| WorkflowError::Io {
        path: path.to_owned(),
        source,
    })?;
    let de = serde_norway::Deserializer::from_str(&text);
    serde_path_to_error::deserialize(de).map_err(|e| {
        let at = e.path().to_string();
        let inner = e.into_inner();
        WorkflowError::Parse {
            path: path.to_owned(),
            message: if at == "." {
                inner.to_string()
            } else {
                format!("{at}: {inner}")
            },
        }
    })
}

/// Parse and validate `path` against the plugins in `registry`.
pub fn load(path: &Path, registry: &Registry) -> Result<LoadedWorkflow, WorkflowError> {
    let workflow = parse(path)?;
    let findings = validate(&workflow, registry);
    if findings.iter().any(|f| f.severity == Severity::Error) {
        return Err(WorkflowError::Invalid(findings));
    }
    for f in &findings {
        tracing::warn!("{f}");
    }
    let (graph, _) = Graph::build(&workflow.spec.steps);
    let levels = graph.levels().expect("validated: acyclic");
    let base_dir = base_dir(path);
    Ok(LoadedWorkflow {
        workflow,
        path: path.to_owned(),
        base_dir,
        graph,
        levels,
    })
}

fn base_dir(path: &Path) -> PathBuf {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Start the external plugins declared in the workflow at `path` (its
/// `spec.plugins`), check their digests, ask them what they provide and
/// add them to `registry`. Static step inputs of these plugins are also
/// checked by the plugins themselves.
///
/// Entries with a malformed digest are skipped here and reported by
/// [`validate`]. Problems are returned as findings.
pub async fn load_plugins(
    path: &Path,
    wf: &Workflow,
    registry: &mut Registry,
) -> Result<(), WorkflowError> {
    let dir = base_dir(path);
    let mut findings = Vec::new();
    let mut err = |code: &'static str, path: String, message: String| {
        findings.push(Finding {
            severity: Severity::Error,
            code,
            path,
            message,
        });
    };
    let mut loaded = Vec::new();
    for (i, decl) in wf.spec.plugins.iter().enumerate() {
        if !is_sha256(&decl.sha256) {
            continue;
        }
        let at = format!("spec.plugins[{i}]");
        match external::load(&dir.join(&decl.path), &decl.sha256).await {
            Err(e) => {
                let code = match e {
                    external::ExternalError::Digest { .. } => "workflow.plugin-digest",
                    _ => "workflow.plugin-load",
                };
                err(code, at, error_chain(&e));
            }
            Ok(plugins) => {
                for p in plugins {
                    let name = p.info().name;
                    match registry.register(p.clone().into_plugin()) {
                        Ok(()) => loaded.push(p),
                        Err(e) => err("workflow.plugin-name", at.clone(), format!("`{name}`: {e}")),
                    }
                }
            }
        }
    }
    for (i, s) in wf.spec.steps.iter().enumerate() {
        let Some(p) = loaded.iter().find(|p| p.info().name == s.uses) else {
            continue;
        };
        let mut templated = false;
        graph::walk(&s.with, &mut |t| templated |= is_template(t));
        if templated || p.validate(&s.with).is_err() {
            // Rendered inputs are checked before the step runs; schema
            // errors are reported by `validate`.
            continue;
        }
        if let Err(e) = p.check(&s.with).await {
            err(
                "workflow.plugin-input",
                format!("spec.steps[{i}].with"),
                e.message,
            );
        }
    }
    if findings.is_empty() {
        Ok(())
    } else {
        Err(WorkflowError::Invalid(findings))
    }
}

fn error_chain(e: &dyn std::error::Error) -> String {
    let mut out = e.to_string();
    let mut cur = e.source();
    while let Some(c) = cur {
        out.push_str(": ");
        out.push_str(&c.to_string());
        cur = c.source();
    }
    out
}

fn is_ident(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn is_dns_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

/// All problems in `wf`, errors first. Plugins are looked up in `registry`;
/// inputs without templates are checked against the plugin's input type.
pub fn validate(wf: &Workflow, registry: &Registry) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut err = |code: &'static str, path: String, message: String| {
        out.push(Finding {
            severity: Severity::Error,
            code,
            path,
            message,
        });
    };
    if wf.api_version != API_VERSION {
        err(
            "workflow.api-version",
            "apiVersion".into(),
            format!("must be `{API_VERSION}`"),
        );
    }
    if !is_dns_label(&wf.metadata.name) {
        err(
            "workflow.name",
            "metadata.name".into(),
            "must be a DNS label (lowercase letters, digits, `-`)".into(),
        );
    }
    let spec = &wf.spec;
    if spec.concurrency == 0 {
        err(
            "workflow.concurrency",
            "spec.concurrency".into(),
            "must be at least 1".into(),
        );
    }
    for name in spec.inputs.keys() {
        if !is_ident(name) {
            err(
                "workflow.input-name",
                format!("spec.inputs.{name}"),
                "must be lowercase letters, digits and `_`, starting with a letter".into(),
            );
        }
    }
    for (i, p) in spec.plugins.iter().enumerate() {
        if !is_sha256(&p.sha256) {
            err(
                "workflow.plugin-sha256",
                format!("spec.plugins[{i}].sha256"),
                "must be 64 lowercase hex characters (the output of `sha256sum`)".into(),
            );
        }
    }
    if spec.steps.is_empty() {
        err(
            "workflow.empty",
            "spec.steps".into(),
            "a workflow needs at least one step".into(),
        );
    }
    let mut seen = HashSet::new();
    for (i, s) in spec.steps.iter().enumerate() {
        let at = format!("spec.steps[{i}]");
        if !is_ident(&s.id) {
            err(
                "workflow.step-id",
                format!("{at}.id"),
                format!(
                    "`{}` must be lowercase letters, digits and `_`, starting with a letter",
                    s.id
                ),
            );
        }
        if !seen.insert(s.id.as_str()) {
            err(
                "workflow.duplicate-step",
                format!("{at}.id"),
                format!("`{}` is defined twice", s.id),
            );
        }
        if s.needs.contains(&s.id) || graph::references(s).contains(&s.id) {
            err(
                "workflow.self-dependency",
                at.clone(),
                format!("`{}` depends on itself", s.id),
            );
        }
        match registry.get(&s.uses) {
            None => err(
                "workflow.unknown-plugin",
                format!("{at}.uses"),
                format!("no plugin named `{}` (see `kiti plugin list`)", s.uses),
            ),
            Some(p) => {
                let mut templated = false;
                graph::walk(&s.with, &mut |t| templated |= is_template(t));
                if !templated && let Err(e) = p.validate(&s.with) {
                    err("workflow.plugin-input", format!("{at}.with"), e.message);
                }
            }
        }
    }
    let (g, dangling) = Graph::build(&spec.steps);
    for d in dangling {
        let at = format!("spec.steps[{}]", d.step);
        let how = if d.inferred { "references" } else { "needs" };
        err(
            "workflow.unknown-dependency",
            if d.inferred {
                at
            } else {
                format!("{at}.needs")
            },
            format!("{how} `{}`, which is not a step of this workflow", d.target),
        );
    }
    if let Err(stuck) = g.levels() {
        let ids: Vec<&str> = stuck.iter().map(|&i| spec.steps[i].id.as_str()).collect();
        // Self-dependencies are reported above; only report real cycles.
        if stuck.iter().any(|&i| g.deps[i].iter().any(|&j| j != i)) {
            err(
                "workflow.cycle",
                "spec.steps".into(),
                format!("dependency cycle among: {}", ids.join(", ")),
            );
        }
    }
    out.sort_by_key(|f| std::cmp::Reverse(f.severity));
    out
}

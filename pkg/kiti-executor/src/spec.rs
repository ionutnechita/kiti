// SPDX-License-Identifier: Apache-2.0
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use kiti_api::v1alpha1::{API_VERSION, Command, Executor, ExecutorSpec};

use crate::ExecutorError;

/// Read, parse and validate an executor spec. Returns the spec and the
/// directory relative `src`/`dst` paths resolve against.
pub fn load_spec(path: &Path) -> Result<(Executor, PathBuf), ExecutorError> {
    let text = std::fs::read_to_string(path).map_err(|source| ExecutorError::Io {
        path: path.to_owned(),
        source,
    })?;
    let spec: Executor = serde_norway::from_str(&text).map_err(|e| ExecutorError::Parse {
        path: path.to_owned(),
        message: e.to_string(),
    })?;
    if spec.api_version != API_VERSION {
        return Err(ExecutorError::Parse {
            path: path.to_owned(),
            message: format!("apiVersion must be `{API_VERSION}`"),
        });
    }
    validate_spec(&spec.spec)?;
    let base = path
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    Ok((spec, base))
}

/// Structural checks that the types cannot express.
pub fn validate_spec(spec: &ExecutorSpec) -> Result<(), ExecutorError> {
    let bad = |m: String| Err(ExecutorError::Invalid(m));
    if spec.concurrency == 0 {
        return bad("`concurrency` must be at least 1".into());
    }
    let mut names = HashSet::new();
    for step in &spec.steps {
        let n = &step.name;
        if !names.insert(n.as_str()) {
            return bad(format!("step `{n}` defined twice"));
        }
        let t = &step.targets;
        if t.day0 && (!t.roles.is_empty() || !t.nodes.is_empty() || !t.exclude_roles.is_empty()) {
            return bad(format!(
                "step `{n}`: `day0` cannot be combined with node selectors"
            ));
        }
        if step.commands.is_empty() {
            return bad(format!("step `{n}` has no commands"));
        }
        for c in &step.commands {
            match c {
                Command::Run(r) if r.argv.is_empty() => {
                    return bad(format!("step `{n}`: `run` needs a non-empty argv"));
                }
                Command::PushImage(p) => {
                    let set = |v: &Option<String>| v.as_ref().is_some_and(|s| !s.is_empty());
                    if set(&p.archive) == set(&p.local_image) || p.image.is_empty() {
                        return bad(format!(
                            "step `{n}`: `pushImage` needs `image` and exactly one of `archive`, `localImage`"
                        ));
                    }
                    if p.local_image.is_some() && !t.day0 {
                        return bad(format!(
                            "step `{n}`: `pushImage` with `localImage` reads the Day-0 host's container runtime; target `day0`"
                        ));
                    }
                }
                Command::PushFile(p) if p.src.is_empty() || p.artifact.is_empty() => {
                    return bad(format!("step `{n}`: `pushFile` needs `src` and `artifact`"));
                }
                Command::Put(p) => {
                    if p.content.is_some() == p.src.is_some() {
                        return bad(format!(
                            "step `{n}`: `put` needs exactly one of `content`, `src`"
                        ));
                    }
                    parse_mode(&p.mode)
                        .map_err(|m| ExecutorError::Invalid(format!("step `{n}`: {m}")))?;
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Parse an octal mode string like `"0644"`.
pub(crate) fn parse_mode(s: &str) -> Result<u32, String> {
    u32::from_str_radix(s.trim_start_matches("0o"), 8)
        .ok()
        .filter(|m| *m <= 0o7777)
        .ok_or_else(|| format!("invalid mode `{s}`, expected octal like \"0644\""))
}

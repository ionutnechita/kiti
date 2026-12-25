// SPDX-License-Identifier: Apache-2.0
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use kiti_api::v1alpha1::{API_VERSION, Kit};
use kiti_template::Engine;
use miette::{NamedSource, SourceSpan};
use serde_norway::{Mapping, Value};

use crate::{ConfigError, merge};

/// Maximum import nesting.
pub const MAX_IMPORT_DEPTH: usize = 16;

/// A kit with its provenance.
#[derive(Debug)]
pub struct LoadedKit {
    pub kit: Kit,
    /// Directory of the top-level kit file; relative paths resolve here.
    pub base_dir: PathBuf,
    /// Every file that contributed, in merge order (lowest layer first).
    pub sources: Vec<PathBuf>,
}

/// Loads kits. Holds the template engine; create once, reuse.
#[derive(Debug, Default)]
pub struct Loader {
    engine: Engine,
}

impl Loader {
    pub fn new() -> Self {
        Self::default()
    }

    /// Load `path`, resolve imports, merge and deserialize.
    pub fn load(&self, path: &Path) -> Result<LoadedKit, ConfigError> {
        let mut stack = Vec::new();
        let mut sources = Vec::new();
        let mut merged = self.load_layer(path, &mut stack, &mut sources)?;
        merge::apply_node_defaults(&mut merged);
        let kit: Kit = serde_path_to_error::deserialize(merged).map_err(|e| {
            let field = e.path().to_string();
            ConfigError::Schema {
                field: if field == "." { "<root>".into() } else { field },
                message: e.into_inner().to_string(),
                sources: sources.clone(),
            }
        })?;
        let base_dir = sources
            .last()
            .and_then(|p| p.parent())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        Ok(LoadedKit {
            kit,
            base_dir,
            sources,
        })
    }

    /// Render and parse one file, then fold its imports below it.
    fn load_layer(
        &self,
        path: &Path,
        stack: &mut Vec<PathBuf>,
        sources: &mut Vec<PathBuf>,
    ) -> Result<Value, ConfigError> {
        let path = std::fs::canonicalize(path).map_err(|source| ConfigError::Io {
            path: path.to_owned(),
            source,
        })?;
        if stack.contains(&path) {
            let mut chain = stack.clone();
            chain.push(path);
            return Err(ConfigError::ImportCycle { chain });
        }
        if stack.len() >= MAX_IMPORT_DEPTH {
            return Err(ConfigError::ImportDepth {
                path,
                max: MAX_IMPORT_DEPTH,
            });
        }
        let dir = path.parent().unwrap_or(Path::new("/")).to_owned();

        let text = std::fs::read_to_string(&path).map_err(|source| ConfigError::Io {
            path: path.clone(),
            source,
        })?;
        let name = path.display().to_string();
        let ctx = BTreeMap::from([
            ("kit_dir", dir.display().to_string()),
            ("kit_file", name.clone()),
        ]);
        let rendered = self.engine.render(&name, &text, ctx)?;
        let mut doc = parse_yaml(&path, &rendered, rendered != text)?;
        let imports = take_header(&path, &mut doc)?;

        stack.push(path.clone());
        let mut acc = Value::Mapping(Mapping::new());
        for import in imports {
            tracing::debug!(from = %path.display(), import, "loading import");
            let layer = self.load_layer(&dir.join(&import), stack, sources)?;
            merge(&mut acc, layer);
        }
        stack.pop();

        merge(&mut acc, doc);
        sources.push(path);
        Ok(acc)
    }
}

fn parse_yaml(path: &Path, text: &str, was_rendered: bool) -> Result<Value, ConfigError> {
    serde_norway::from_str(text).map_err(|e| {
        let span = e.location().map(|l| SourceSpan::from(l.index()..l.index()));
        let label = if was_rendered {
            format!("{} (rendered)", path.display())
        } else {
            path.display().to_string()
        };
        ConfigError::Yaml {
            path: path.to_owned(),
            message: e.to_string(),
            src: NamedSource::new(label, text.to_owned()),
            span,
        }
    })
}

/// Check `apiVersion`/`kind` and remove `imports`, returning it.
fn take_header(path: &Path, doc: &mut Value) -> Result<Vec<String>, ConfigError> {
    let header = |message: String| ConfigError::Header {
        path: path.to_owned(),
        message,
    };
    let map = doc
        .as_mapping_mut()
        .ok_or_else(|| header("top level must be a mapping".into()))?;
    match map.get("apiVersion").and_then(Value::as_str) {
        Some(API_VERSION) => {}
        Some(other) => return Err(header(format!("unsupported apiVersion `{other}`"))),
        None => return Err(header("missing `apiVersion`".into())),
    }
    match map.get("kind").and_then(Value::as_str) {
        Some("Kit") => {}
        Some(other) => return Err(header(format!("expected kind `Kit`, found `{other}`"))),
        None => return Err(header("missing `kind`".into())),
    }
    match map.remove("imports") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Sequence(items)) => items
            .into_iter()
            .map(|v| match v {
                Value::String(s) => Ok(s),
                _ => Err(header("`imports` must be a list of paths".into())),
            })
            .collect(),
        Some(_) => Err(header("`imports` must be a list of paths".into())),
    }
}

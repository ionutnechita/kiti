// SPDX-License-Identifier: Apache-2.0
//! The contract between the workflow engine and the work it orchestrates.
//!
//! A [`Plugin`] takes a JSON input and returns a JSON output. Most plugins
//! are written against [`TypedPlugin`], which declares Rust input/output
//! types: the input is checked (unknown fields rejected) before the plugin
//! runs, and its JSON Schema is published for documentation and editors.
//!
//! Plugins are looked up by name in a [`Registry`]. Names are dotted,
//! `<namespace>.<name>` (for example `core.download`).
//!
//! Besides in-process plugins, [`external`] runs plugins as separate
//! executables speaking a small JSON-RPC protocol.

mod error;
pub mod external;
pub mod mock;
mod registry;

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use kiti_config::LoadedKit;
use kiti_core::Workspace;
use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

pub use error::{PluginError, PluginErrorKind};
pub use registry::{Registry, RegistryError};

/// What the engine needs to know about a plugin.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInfo {
    pub name: String,
    pub description: String,
    /// JSON Schema of the input.
    pub input: schemars::Schema,
    /// JSON Schema of the output.
    pub output: schemars::Schema,
    /// Whether a successful result may be reused on a later run when the
    /// input is unchanged. Plugins that observe the outside world (probes,
    /// checks) set this to `false` so they run every time.
    pub reusable: bool,
    /// Where the plugin's code comes from.
    pub origin: PluginOrigin,
}

/// Where a plugin's code comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PluginOrigin {
    /// Compiled into kiti.
    Builtin,
    /// An executable pinned by digest (see [`external`]).
    External {
        path: std::path::PathBuf,
        sha256: String,
    },
}

/// Receives a plugin's messages for the person running the workflow.
pub type Notifier = Arc<dyn Fn(&str) + Send + Sync>;

/// Everything a running plugin may use besides its input.
#[derive(Clone)]
pub struct PluginContext {
    /// Workspace of the run (state, cache and run directories).
    pub workspace: Workspace,
    /// The kit the workflow runs for, when there is one.
    pub kit: Option<Arc<LoadedKit>>,
    /// Directory of the workflow file; relative paths in inputs resolve here.
    pub base_dir: std::path::PathBuf,
    /// Name of the workflow being run.
    pub workflow: String,
    /// Id of the step being run.
    pub step: String,
    /// Fires when the run is being cancelled; long operations should stop.
    pub cancel: CancellationToken,
    /// Shows messages to the person running the workflow (see
    /// [`PluginContext::notify`]).
    pub notifier: Option<Notifier>,
}

impl fmt::Debug for PluginContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginContext")
            .field("workspace", &self.workspace.root())
            .field("kit", &self.kit.as_ref().map(|k| &k.kit.metadata.name))
            .field("base_dir", &self.base_dir)
            .field("workflow", &self.workflow)
            .field("step", &self.step)
            .finish_non_exhaustive()
    }
}

impl PluginContext {
    /// The kit, or an error explaining that the plugin needs one.
    pub fn require_kit(&self) -> Result<&LoadedKit, PluginError> {
        self.kit
            .as_deref()
            .ok_or_else(|| PluginError::fatal("this plugin needs a kit (pass --kit)"))
    }

    /// Resolve `path` against the workflow's directory.
    pub fn resolve(&self, path: &std::path::Path) -> std::path::PathBuf {
        if path.is_absolute() {
            path.to_owned()
        } else {
            self.base_dir.join(path)
        }
    }

    /// Tell the person running the workflow `message` (something to do or
    /// know now, not a log line); logged as a warning without a notifier.
    pub fn notify(&self, message: &str) {
        if let Some(n) = &self.notifier {
            n(message);
        } else {
            tracing::warn!(step = %self.step, "{message}");
        }
    }
}

/// A unit of work the engine can run.
#[async_trait]
pub trait Plugin: Send + Sync + fmt::Debug {
    fn info(&self) -> PluginInfo;

    /// Check an input without running anything.
    fn validate(&self, input: &Value) -> Result<(), PluginError>;

    async fn run(&self, ctx: &PluginContext, input: Value) -> Result<Value, PluginError>;
}

/// A plugin with typed input and output. Implement this and register it
/// with [`Registry::register_typed`].
#[async_trait]
pub trait TypedPlugin: Send + Sync + fmt::Debug + 'static {
    type Input: DeserializeOwned + JsonSchema + Send;
    type Output: Serialize + JsonSchema;

    const NAME: &'static str;
    const DESCRIPTION: &'static str;
    /// See [`PluginInfo::reusable`].
    const REUSABLE: bool = true;

    async fn run(
        &self,
        ctx: &PluginContext,
        input: Self::Input,
    ) -> Result<Self::Output, PluginError>;
}

/// Adapter from [`TypedPlugin`] to [`Plugin`].
#[derive(Debug)]
pub(crate) struct Typed<P>(pub(crate) P);

fn parse<T: DeserializeOwned>(input: &Value) -> Result<T, PluginError> {
    // `null` means "no input": treat it as an empty object so input types
    // with all-default fields work without `with:`.
    let empty = Value::Object(serde_json::Map::new());
    let v = if input.is_null() { &empty } else { input };
    serde_path_to_error::deserialize(v).map_err(|e| {
        let path = e.path().to_string();
        let inner = e.into_inner();
        if path == "." {
            PluginError::invalid_input(inner)
        } else {
            PluginError::invalid_input(format!("{path}: {inner}"))
        }
    })
}

#[async_trait]
impl<P: TypedPlugin> Plugin for Typed<P> {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: P::NAME.to_owned(),
            description: P::DESCRIPTION.to_owned(),
            input: schemars::schema_for!(P::Input),
            output: schemars::schema_for!(P::Output),
            reusable: P::REUSABLE,
            origin: PluginOrigin::Builtin,
        }
    }

    fn validate(&self, input: &Value) -> Result<(), PluginError> {
        parse::<P::Input>(input).map(drop)
    }

    async fn run(&self, ctx: &PluginContext, input: Value) -> Result<Value, PluginError> {
        let typed = parse::<P::Input>(&input)?;
        let out = self.0.run(ctx, typed).await?;
        serde_json::to_value(out).map_err(|e| PluginError::fatal(format!("output: {e}")))
    }
}

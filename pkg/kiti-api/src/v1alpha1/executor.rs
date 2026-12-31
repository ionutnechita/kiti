// SPDX-License-Identifier: Apache-2.0
//! Executor specs: ordered steps of commands run on selected machines.
//!
//! String fields marked *templated* are rendered per target with minijinja;
//! the context holds `node` (`name`, `address`, `roles`, `labels`; absent
//! on the Day-0 host), `target` (the target name), `vars` (caller
//! supplied) and, when run for a kit, `kit` (the merged kit, secrets as
//! references), `host.address`, `registry` (`host`, `port`, `caFile`) and
//! `workspace` (the kit's directory).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Metadata, Role};

/// `kind` of an [`Executor`] document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum ExecutorKind {
    Executor,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Executor {
    pub api_version: String,
    pub kind: ExecutorKind,
    pub metadata: Metadata,
    pub spec: ExecutorSpec,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecutorSpec {
    /// Maximum targets worked on at the same time within a step.
    #[serde(default = "default_concurrency")]
    pub concurrency: usize,
    /// Default per-command timeout.
    #[serde(
        default,
        with = "humantime_serde",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<String>")]
    pub timeout: Option<Duration>,
    /// Steps run in order; a step starts when the previous one finished on
    /// every target.
    pub steps: Vec<Step>,
}

fn default_concurrency() -> usize {
    8
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Step {
    pub name: String,
    #[serde(default)]
    pub targets: Targets,
    /// minijinja expression evaluated per target; the step is skipped on
    /// targets where it is false. Example: `node.labels.gpu == "true"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    pub commands: Vec<Command>,
    /// Keep going with later steps even if this one failed somewhere.
    #[serde(default)]
    pub continue_on_error: bool,
}

/// Which machines a step runs on.
///
/// With no field set the step runs on every node. `day0` selects the
/// Day-0 host only and cannot be combined with node selectors.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Targets {
    #[serde(default)]
    pub day0: bool,
    /// Nodes having at least one of these roles.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<Role>,
    /// Nodes by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<String>,
    /// Drop nodes having any of these roles.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_roles: Vec<Role>,
    /// Only the first selected node (in kit order), e.g. to initialise a
    /// cluster once.
    #[serde(default)]
    pub first: bool,
    /// Matching nothing is an error unless set.
    #[serde(default)]
    pub optional: bool,
}

/// One command, selected by `type`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Command {
    /// Run a program. No shell is involved; each element is one argument.
    Run(RunCommand),
    /// Run a POSIX `sh` script (`sh -euc <script>`).
    Script(ScriptCommand),
    /// Write a file on the target.
    Put(PutCommand),
    /// Copy a file from the target to the Day-0 host.
    Fetch(FetchCommand),
    /// Push an image archive from the target into the Day-0 registry.
    PushImage(PushImageCommand),
    /// Push a file from the target into the Day-0 registry.
    PushFile(PushFileCommand),
}

impl Command {
    /// The command's own `when` condition.
    pub fn when(&self) -> Option<&str> {
        match self {
            Self::Run(c) => c.when.as_deref(),
            Self::Script(c) => c.when.as_deref(),
            Self::Put(c) => c.when.as_deref(),
            Self::Fetch(c) => c.when.as_deref(),
            Self::PushImage(c) => c.when.as_deref(),
            Self::PushFile(c) => c.when.as_deref(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunCommand {
    /// minijinja expression, like a step's `when`: the command is skipped
    /// on targets where it is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// Program and arguments (templated).
    pub argv: Vec<String>,
    #[serde(default)]
    pub sudo: bool,
    /// Environment variables (values templated, never logged).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(
        default,
        with = "humantime_serde",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<String>")]
    pub timeout: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScriptCommand {
    /// minijinja expression, like a step's `when`: the command is skipped
    /// on targets where it is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// Script body (templated).
    pub script: String,
    #[serde(default)]
    pub sudo: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(
        default,
        with = "humantime_serde",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<String>")]
    pub timeout: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PutCommand {
    /// minijinja expression, like a step's `when`: the command is skipped
    /// on targets where it is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// Destination path on the target (templated).
    pub dst: String,
    /// File content (templated). Exactly one of `content` / `src`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Local file to copy, relative to the spec file (not templated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src: Option<PathBuf>,
    /// Octal mode, e.g. `"0644"`.
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default)]
    pub sudo: bool,
}

fn default_mode() -> String {
    "0644".into()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FetchCommand {
    /// minijinja expression, like a step's `when`: the command is skipped
    /// on targets where it is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// Path on the target (templated).
    pub src: String,
    /// Local destination (templated, e.g. `out/{{ target }}.log`), relative
    /// to the spec file.
    pub dst: String,
    #[serde(default)]
    pub sudo: bool,
}

/// Push an image into the Day-0 registry: an archive (`docker save` /
/// `podman save` output, or an OCI layout tarball) from the target, or
/// (`localImage`, Day-0 steps only) an image of the Day-0 host's Docker or
/// Podman store. The archive is copied to the Day-0 host and pushed from
/// there: the target needs no registry credentials.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushImageCommand {
    /// minijinja expression, like a step's `when`: the command is skipped
    /// on targets where it is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// Archive path on the target (templated). It must hold one image.
    /// Exactly one of `archive` / `localImage`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
    /// Image in the Day-0 host's container runtime (templated), e.g.
    /// `sensor:1.4.0` after a local `docker build`. Only in steps that
    /// target `day0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_image: Option<String>,
    /// Repository and tag in the Day-0 registry (templated), e.g.
    /// `apps/sensor:1.4.0`.
    pub image: String,
    /// Read the archive as root.
    #[serde(default)]
    pub sudo: bool,
}

/// Push a file of the target into the Day-0 registry as an OCI artifact, at
/// `<registry>/files/<artifact>`. A node's file is copied to the Day-0 host
/// and pushed from there: the node needs no registry credentials.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushFileCommand {
    /// minijinja expression, like a step's `when`: the command is skipped
    /// on targets where it is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// Path of the file on the target (templated).
    pub src: String,
    /// Name and tag in the Day-0 registry (templated), e.g.
    /// `fw/bios:1.2`.
    pub artifact: String,
    /// Read the file as root.
    #[serde(default)]
    pub sudo: bool,
}

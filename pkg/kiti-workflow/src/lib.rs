// SPDX-License-Identifier: Apache-2.0
//! The workflow engine.
//!
//! A [`Workflow`](kiti_api::v1alpha1::Workflow) is a graph of plugin
//! invocations. The engine:
//!
//! - **checks everything first** ([`validate`]): unknown plugins, bad ids,
//!   missing dependencies, cycles and invalid static inputs are reported
//!   together, before anything runs;
//! - **orders by data**: a step depends on the steps it `needs` and on every
//!   step whose outputs it references, and independent steps run
//!   concurrently (bounded by `concurrency`);
//! - **fails fast and safely**: after a failure no new step starts, running
//!   ones finish, and the rest are reported as not run;
//! - **resumes**: results are recorded in `.kiti/run/workflows/<name>.json`
//!   after every step; a later run reuses a step whose plugin and rendered
//!   input (for an external plugin, also the kit) are unchanged, so a failed
//!   run continues where it stopped;
//! - **runs external plugins** ([`load_plugins`]): executables declared in
//!   `spec.plugins`, pinned by SHA-256, used by steps like built-ins;
//! - **plans** ([`plan`]): shows the order, the parallel groups and which
//!   steps would be reused, without running anything.

mod error;
mod graph;
mod load;
mod render;
mod report;
mod run;
mod state;

pub use error::WorkflowError;
pub use graph::Graph;
pub use load::{LoadedWorkflow, load, load_plugins, parse, validate};
pub use report::{Plan, PlannedStep, StepReport, StepStatus, WorkflowReport};
pub use run::{Event, Observer, RunOptions, plan, run};
pub use state::{StateFile, StepRecord};

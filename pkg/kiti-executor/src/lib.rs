// SPDX-License-Identifier: Apache-2.0
//! Declarative command execution across the Day-0 host and cluster nodes.
//!
//! An [`Executor`](kiti_api::v1alpha1::Executor) spec lists steps; each step
//! selects targets (by role, name, or the Day-0 host), optionally filters
//! them with a `when` expression, and runs typed commands on each. Steps run
//! in order; targets within a step run concurrently (bounded).
//!
//! Failures on one target never hide the others: the [`Report`] holds a
//! result per step and target.

mod error;
mod inventory;
mod report;
mod run;
mod spec;
mod staging;

pub use error::ExecutorError;
pub use inventory::{Inventory, Target, selected_nodes};
pub use report::{Report, Status, StepReport, TargetResult};
pub use run::{
    ExportImageFn, FilePusher, ImageExporter, ImagePusher, PushFileFn, PushImageFn, RunOptions,
    Runner,
};
pub use spec::{load_spec, validate_spec};
pub use staging::Staging;

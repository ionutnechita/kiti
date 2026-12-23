// SPDX-License-Identifier: Apache-2.0

use std::fmt;

use serde::Serialize;
use serde_json::Value;

/// Outcome of one step.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "status", content = "reason")]
pub enum StepStatus {
    Ok,
    /// Result reused from an earlier run (same plugin and input).
    Reused,
    Skipped(String),
    Failed(String),
    /// Not started because the run stopped (failure or cancellation).
    NotRun(String),
}

impl StepStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Reused => "reused",
            Self::Skipped(_) => "skipped",
            Self::Failed(_) => "FAILED",
            Self::NotRun(_) => "not run",
        }
    }

    pub fn succeeded(&self) -> bool {
        matches!(self, Self::Ok | Self::Reused)
    }

    fn reason(&self) -> Option<&str> {
        match self {
            Self::Skipped(r) | Self::Failed(r) | Self::NotRun(r) => Some(r),
            Self::Ok | Self::Reused => None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepReport {
    pub id: String,
    pub uses: String,
    #[serde(flatten)]
    pub status: StepStatus,
    pub attempts: u32,
    pub duration_ms: u64,
    /// Omitted for confidential steps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outputs: Option<Value>,
}

/// Result of [`run`](crate::run), steps in workflow order.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowReport {
    pub workflow: String,
    pub cancelled: bool,
    pub steps: Vec<StepReport>,
}

impl WorkflowReport {
    /// No step failed and the run was not cancelled.
    pub fn success(&self) -> bool {
        !self.cancelled
            && !self
                .steps
                .iter()
                .any(|s| matches!(s.status, StepStatus::Failed(_)))
    }
}

fn secs(ms: u64) -> String {
    // Durations above 2^52 ms do not occur.
    #[expect(clippy::cast_precision_loss)]
    let s = ms as f64 / 1000.0;
    format!("{s:.1}s")
}

impl fmt::Display for WorkflowReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let w = self.steps.iter().map(|s| s.id.len()).max().unwrap_or(0);
        let u = self.steps.iter().map(|s| s.uses.len()).max().unwrap_or(0);
        for s in &self.steps {
            write!(f, "  {:<7}  {:<w$}  {:<u$}", s.status.label(), s.id, s.uses)?;
            if matches!(s.status, StepStatus::Ok | StepStatus::Failed(_)) {
                write!(f, "  {}", secs(s.duration_ms))?;
                if s.attempts > 1 {
                    write!(f, " ({} attempts)", s.attempts)?;
                }
            }
            if let Some(r) = s.status.reason() {
                // `uses` is padded; the reason goes on its own line.
                write!(f, "\n  {:<7}  {:<w$}  └ {r}", "", "")?;
            }
            writeln!(f)?;
        }
        let ok = self.steps.iter().filter(|s| s.status.succeeded()).count();
        let verdict = if self.cancelled {
            "cancelled"
        } else if self.success() {
            "succeeded"
        } else {
            "failed"
        };
        write!(
            f,
            "workflow `{}` {verdict}: {ok}/{} steps done",
            self.workflow,
            self.steps.len()
        )
    }
}

/// One step in a [`Plan`].
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedStep {
    pub id: String,
    pub uses: String,
    pub needs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// A successful earlier result exists; it is reused if the rendered
    /// input turns out unchanged.
    pub previously_completed: bool,
}

/// What [`run`](crate::run) would do: parallel groups in order.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub workflow: String,
    pub concurrency: usize,
    pub levels: Vec<Vec<PlannedStep>>,
}

impl fmt::Display for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "workflow `{}` (up to {} steps at once):",
            self.workflow, self.concurrency
        )?;
        for (n, level) in self.levels.iter().enumerate() {
            writeln!(f, "  group {}:", n + 1)?;
            for s in level {
                write!(f, "    {}  {}", s.id, s.uses)?;
                if !s.needs.is_empty() {
                    write!(f, "  after {}", s.needs.join(", "))?;
                }
                if let Some(c) = &s.condition {
                    write!(f, "  if {c}")?;
                }
                if s.previously_completed {
                    write!(f, "  [done earlier]")?;
                }
                writeln!(f)?;
            }
        }
        Ok(())
    }
}

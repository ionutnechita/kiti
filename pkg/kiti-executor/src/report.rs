// SPDX-License-Identifier: Apache-2.0
use std::fmt;

use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", content = "detail", rename_all = "lowercase")]
pub enum Status {
    Ok,
    /// `when` was false.
    Skipped,
    /// Dry run: the rendered commands that would run.
    Planned(Vec<String>),
    Failed(String),
}

#[derive(Clone, Debug, Serialize)]
pub struct TargetResult {
    pub target: String,
    #[serde(flatten)]
    pub status: Status,
    pub duration_ms: u128,
}

#[derive(Clone, Debug, Serialize)]
pub struct StepReport {
    pub name: String,
    pub results: Vec<TargetResult>,
}

impl StepReport {
    pub fn failed(&self) -> bool {
        self.results
            .iter()
            .any(|r| matches!(r.status, Status::Failed(_)))
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Report {
    pub steps: Vec<StepReport>,
    /// Set when a failing step stopped the run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped_at: Option<String>,
}

impl Report {
    pub fn success(&self) -> bool {
        !self.steps.iter().any(StepReport::failed)
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for step in &self.steps {
            writeln!(f, "step {}", step.name)?;
            for r in &step.results {
                match &r.status {
                    Status::Ok => writeln!(f, "  ok      {} ({} ms)", r.target, r.duration_ms)?,
                    Status::Skipped => writeln!(f, "  skipped {}", r.target)?,
                    Status::Planned(cmds) => {
                        writeln!(f, "  plan    {}", r.target)?;
                        for c in cmds {
                            writeln!(f, "          {c}")?;
                        }
                    }
                    Status::Failed(e) => {
                        writeln!(
                            f,
                            "  FAILED  {}: {}",
                            r.target,
                            e.replace('\n', "\n          ")
                        )?;
                    }
                }
            }
        }
        if let Some(s) = &self.stopped_at {
            writeln!(f, "stopped after failing step `{s}`")?;
        }
        Ok(())
    }
}

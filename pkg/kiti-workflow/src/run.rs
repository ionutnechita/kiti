// SPDX-License-Identifier: Apache-2.0
//! Scheduling and running steps.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kiti_api::v1alpha1::{Workflow, WorkflowStep};
use kiti_config::{Finding, LoadedKit, Severity};
use kiti_core::Workspace;
use kiti_plugin::{Plugin, PluginContext, PluginError, PluginOrigin, Registry};
use kiti_template::Engine;
use serde_json::{Map, Value, json};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::render::render_value;
use crate::state::{RunLock, StateFile, StepRecord, input_hash, now};
use crate::{
    LoadedWorkflow, Plan, PlannedStep, StepReport, StepStatus, WorkflowError, WorkflowReport,
};

/// Longest wait between two attempts of a step.
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// How long a plugin may keep running after it was told to stop (step
/// timeout or cancellation), so it can clean up.
const STOP_GRACE: Duration = Duration::from_secs(10);

/// Progress notifications, for live output.
#[derive(Clone, Debug)]
pub enum Event {
    Started {
        step: String,
        attempt: u32,
    },
    Retrying {
        step: String,
        attempt: u32,
        delay: Duration,
        error: String,
    },
    Finished {
        step: String,
        status: StepStatus,
    },
    /// A step's message for the person running the workflow
    /// ([`kiti_plugin::PluginContext::notify`]).
    Notice {
        step: String,
        message: String,
    },
}

pub type Observer = Arc<dyn Fn(&Event) + Send + Sync>;

#[derive(Clone)]
pub struct RunOptions {
    pub workspace: Workspace,
    pub kit: Option<Arc<LoadedKit>>,
    /// Values for the workflow's `inputs` (`--var name=value`).
    pub vars: BTreeMap<String, String>,
    /// Ignore recorded results and run every step.
    pub fresh: bool,
    /// Cancel the run: no new step starts and running plugins are told to
    /// stop.
    pub cancel: CancellationToken,
    /// Wait before the first retry; doubles for each further one.
    pub retry_backoff: Duration,
    pub observer: Option<Observer>,
}

impl RunOptions {
    pub fn new(workspace: Workspace) -> Self {
        Self {
            workspace,
            kit: None,
            vars: BTreeMap::new(),
            fresh: false,
            cancel: CancellationToken::new(),
            retry_backoff: Duration::from_secs(1),
            observer: None,
        }
    }

    fn emit(&self, e: &Event) {
        if let Some(o) = &self.observer {
            o(e);
        }
    }
}

impl fmt::Debug for RunOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunOptions")
            .field("workspace", &self.workspace.root())
            .field("kit", &self.kit.as_ref().map(|k| &k.kit.metadata.name))
            .field("vars", &self.vars.keys().collect::<Vec<_>>())
            .field("fresh", &self.fresh)
            .field("retry_backoff", &self.retry_backoff)
            .finish_non_exhaustive()
    }
}

/// Combine declared input defaults with `vars`. Unknown and missing
/// inputs are errors.
fn inputs(wf: &Workflow, vars: &BTreeMap<String, String>) -> Result<Value, WorkflowError> {
    let mut out = Map::new();
    let mut findings = Vec::new();
    for name in vars.keys() {
        if !wf.spec.inputs.contains_key(name) {
            findings.push(Finding {
                severity: Severity::Error,
                code: "workflow.unknown-input",
                path: format!("--var {name}"),
                message: "the workflow declares no such input".into(),
            });
        }
    }
    for (name, decl) in &wf.spec.inputs {
        match (vars.get(name), &decl.default) {
            (Some(v), _) => {
                out.insert(name.clone(), Value::String(v.clone()));
            }
            (None, Some(d)) => {
                out.insert(name.clone(), d.clone());
            }
            (None, None) => findings.push(Finding {
                severity: Severity::Error,
                code: "workflow.missing-input",
                path: format!("spec.inputs.{name}"),
                message: format!("required; pass --var {name}=VALUE"),
            }),
        }
    }
    if findings.is_empty() {
        Ok(Value::Object(out))
    } else {
        Err(WorkflowError::Invalid(findings))
    }
}

/// Describe what [`run`] would do, without running anything.
pub fn plan(lw: &LoadedWorkflow, opts: &RunOptions) -> Result<Plan, WorkflowError> {
    inputs(&lw.workflow, &opts.vars)?;
    let state = if opts.fresh {
        StateFile::new(lw.name())
    } else {
        StateFile::load(&opts.workspace, lw.name())?
    };
    let steps = &lw.workflow.spec.steps;
    let levels = lw
        .levels
        .iter()
        .map(|level| {
            level
                .iter()
                .map(|&i| {
                    let s = &steps[i];
                    PlannedStep {
                        id: s.id.clone(),
                        uses: s.uses.clone(),
                        needs: lw.graph.deps[i]
                            .iter()
                            .map(|&j| steps[j].id.clone())
                            .collect(),
                        condition: s.condition.clone(),
                        previously_completed: !s.confidential
                            && state
                                .steps
                                .get(&s.id)
                                .is_some_and(|r| r.ok && r.plugin == s.uses),
                    }
                })
                .collect()
        })
        .collect();
    Ok(Plan {
        workflow: lw.name().to_owned(),
        concurrency: lw.workflow.spec.concurrency,
        levels,
    })
}

enum Prepared {
    Done(StepStatus, Option<Value>),
    Run {
        plugin: Arc<dyn Plugin>,
        input: Value,
        hash: String,
    },
}

type TaskResult = (usize, Result<Value, PluginError>, u32, Duration);

struct Scheduler<'a> {
    lw: &'a LoadedWorkflow,
    registry: &'a Registry,
    opts: &'a RunOptions,
    engine: Engine,
    base: Map<String, Value>,
    state: StateFile,
    status: Vec<Option<StepStatus>>,
    outputs: Vec<Option<Value>>,
    attempts: Vec<u32>,
    durations: Vec<Duration>,
    waiting: Vec<usize>,
    ready: VecDeque<usize>,
    /// Why the run stopped early, if it did.
    stop: Option<String>,
    cancelled: bool,
}

impl Scheduler<'_> {
    fn steps(&self) -> &[WorkflowStep] {
        &self.lw.workflow.spec.steps
    }

    /// Template context: inputs, kit, and every finished step.
    fn context(&self) -> Value {
        let mut ctx = self.base.clone();
        let mut steps = Map::new();
        for (i, s) in self.steps().iter().enumerate() {
            if let Some(st) = &self.status[i] {
                let mut e = Map::new();
                e.insert("status".into(), json!(st.label()));
                if let Some(o) = &self.outputs[i] {
                    e.insert("outputs".into(), o.clone());
                }
                steps.insert(s.id.clone(), Value::Object(e));
            }
        }
        ctx.insert("steps".into(), Value::Object(steps));
        Value::Object(ctx)
    }

    fn prepare(&self, i: usize) -> Prepared {
        let step = &self.steps()[i];
        let name = format!("{}.{}", self.lw.name(), step.id);
        if step.condition.is_none()
            && let Some(&j) = self.lw.graph.deps[i]
                .iter()
                .find(|&&j| matches!(self.status[j], Some(StepStatus::Skipped(_))))
        {
            let why = format!("`{}` was skipped", self.steps()[j].id);
            return Prepared::Done(StepStatus::Skipped(why), None);
        }
        let ctx = self.context();
        if let Some(cond) = &step.condition {
            match self.engine.eval_bool(&format!("{name}.if"), cond, &ctx) {
                Ok(true) => {}
                Ok(false) => {
                    return Prepared::Done(StepStatus::Skipped("condition is false".into()), None);
                }
                Err(e) => return Prepared::Done(StepStatus::Failed(format!("if: {e}")), None),
            }
        }
        let input = match render_value(&self.engine, &format!("{name}.with"), &step.with, &ctx) {
            Ok(v) => v,
            Err(e) => return Prepared::Done(StepStatus::Failed(format!("with: {e}")), None),
        };
        let plugin = Arc::clone(
            self.registry
                .get(&step.uses)
                .expect("validated: plugin exists"),
        );
        if let Err(e) = plugin.validate(&input) {
            return Prepared::Done(
                StepStatus::Failed(format!("invalid input: {}", e.message)),
                None,
            );
        }
        // An external plugin's identity includes its digest: a new build
        // reruns its steps. It is sent the kit, so that counts as input.
        let hash = match plugin.info().origin {
            PluginOrigin::External { sha256, .. } => {
                let id = format!("{}@sha256:{sha256}", step.uses);
                match &self.opts.kit {
                    Some(k) => input_hash(&id, &json!({"input": input, "kit": k.kit})),
                    None => input_hash(&id, &input),
                }
            }
            PluginOrigin::Builtin => input_hash(&step.uses, &input),
        };
        if !self.opts.fresh
            && !step.confidential
            && plugin.info().reusable
            && let Some(r) = self.state.steps.get(&step.id)
            && r.ok
            && r.plugin == step.uses
            && r.input_sha256 == hash
            && let Some(o) = &r.outputs
        {
            return Prepared::Done(StepStatus::Reused, Some(o.clone()));
        }
        Prepared::Run {
            plugin,
            input,
            hash,
        }
    }

    fn check_cancelled(&mut self) {
        if !self.cancelled && self.opts.cancel.is_cancelled() {
            self.cancelled = true;
            self.stop = Some("the run was cancelled".into());
        }
    }

    fn finish(&mut self, i: usize, status: StepStatus, outputs: Option<Value>) {
        let id = self.steps()[i].id.clone();
        if let StepStatus::Failed(_) = status
            && self.stop.is_none()
        {
            self.stop = Some(format!("`{id}` failed"));
        }
        self.opts.emit(&Event::Finished {
            step: id,
            status: status.clone(),
        });
        if status.succeeded() {
            self.outputs[i] = outputs;
        }
        self.status[i] = Some(status);
        let dependents: Vec<usize> = self.lw.graph.dependents[i].iter().copied().collect();
        for d in dependents {
            self.waiting[d] -= 1;
            if self.waiting[d] == 0 {
                self.ready.push_back(d);
            }
        }
    }

    fn record(
        &mut self,
        i: usize,
        hash: String,
        outputs: Option<&Value>,
    ) -> Result<(), WorkflowError> {
        let step = &self.lw.workflow.spec.steps[i];
        let rec = StepRecord {
            plugin: step.uses.clone(),
            input_sha256: hash,
            ok: outputs.is_some(),
            outputs: outputs.filter(|_| !step.confidential).cloned(),
            finished_at: now(),
        };
        self.state.steps.insert(step.id.clone(), rec);
        self.state.save(&self.opts.workspace)
    }
}

async fn attempt_loop(
    plugin: Arc<dyn Plugin>,
    ctx: PluginContext,
    input: Value,
    timeout: Option<Duration>,
    retries: u32,
    backoff: Duration,
    observer: Option<Observer>,
) -> (Result<Value, PluginError>, u32) {
    let emit = |e: Event| {
        if let Some(o) = &observer {
            o(&e);
        }
    };
    let mut attempt = 0;
    loop {
        attempt += 1;
        emit(Event::Started {
            step: ctx.step.clone(),
            attempt,
        });
        // Each attempt gets its own token, so a timeout stops only it.
        let actx = PluginContext {
            cancel: ctx.cancel.child_token(),
            ..ctx.clone()
        };
        let mut call = std::pin::pin!(plugin.run(&actx, input.clone()));
        let expired = async {
            match timeout {
                Some(t) => tokio::time::sleep(t).await,
                None => std::future::pending().await,
            }
        };
        let stopped = tokio::select! {
            r = &mut call => Ok(r),
            () = expired => Err(PluginError::retryable(format!(
                "timed out after {}s",
                timeout.unwrap_or_default().as_secs_f32()
            ))),
            () = ctx.cancel.cancelled() => Err(PluginError::fatal("cancelled")),
        };
        let res = match stopped {
            Ok(r) => r,
            Err(e) => {
                // Tell the plugin to stop and give it a moment to do so.
                actx.cancel.cancel();
                let _ = tokio::time::timeout(STOP_GRACE, &mut call).await;
                Err(e)
            }
        };
        match res {
            Err(e) if e.is_retryable() && attempt <= retries => {
                let delay = backoff
                    .saturating_mul(1 << (attempt - 1).min(16))
                    .min(MAX_BACKOFF);
                emit(Event::Retrying {
                    step: ctx.step.clone(),
                    attempt,
                    delay,
                    error: e.chain(),
                });
                tokio::select! {
                    () = tokio::time::sleep(delay) => {}
                    () = ctx.cancel.cancelled() => {
                        return (Err(PluginError::fatal("cancelled")), attempt);
                    }
                }
            }
            r => return (r, attempt),
        }
    }
}

/// Run a loaded workflow with the plugins in `registry`.
///
/// Returns a report for every step even when steps fail; `Err` is reserved
/// for problems that prevent running at all (inputs, lock, state file).
pub async fn run(
    lw: &LoadedWorkflow,
    registry: &Registry,
    opts: &RunOptions,
) -> Result<WorkflowReport, WorkflowError> {
    let vars = inputs(&lw.workflow, &opts.vars)?;
    let _lock = RunLock::acquire(&opts.workspace, lw.name())?;
    let mut state = if opts.fresh {
        StateFile::new(lw.name())
    } else {
        StateFile::load(&opts.workspace, lw.name())?
    };
    let steps = &lw.workflow.spec.steps;
    state
        .steps
        .retain(|id, _| steps.iter().any(|s| &s.id == id));
    // Saved before any step starts: a killed run cannot write it later.
    state.unfinished = true;
    state.save(&opts.workspace)?;

    let mut base = Map::new();
    base.insert("vars".into(), vars);
    if let Some(k) = &opts.kit {
        base.insert(
            "kit".into(),
            serde_json::to_value(&k.kit).expect("kit serializes"),
        );
    }
    let n = steps.len();
    let mut s = Scheduler {
        lw,
        registry,
        opts,
        engine: Engine::new(),
        base,
        state,
        status: vec![None; n],
        outputs: vec![None; n],
        attempts: vec![0; n],
        durations: vec![Duration::ZERO; n],
        waiting: lw
            .graph
            .deps
            .iter()
            .map(std::collections::BTreeSet::len)
            .collect(),
        ready: (0..n).filter(|&i| lw.graph.deps[i].is_empty()).collect(),
        stop: None,
        cancelled: false,
    };
    let mut tasks: JoinSet<TaskResult> = JoinSet::new();
    let mut hashes: Vec<Option<String>> = vec![None; n];
    let concurrency = lw.workflow.spec.concurrency.max(1);

    loop {
        s.check_cancelled();
        while s.stop.is_none() && tasks.len() < concurrency {
            let Some(i) = s.ready.pop_front() else { break };
            match s.prepare(i) {
                Prepared::Done(st, out) => {
                    // Failed on its condition or input, without running.
                    if matches!(st, StepStatus::Failed(_)) {
                        s.record(i, String::new(), None)?;
                    }
                    s.finish(i, st, out);
                }
                Prepared::Run {
                    plugin,
                    input,
                    hash,
                } => {
                    hashes[i] = Some(hash);
                    let step = &steps[i];
                    let ctx = PluginContext {
                        workspace: opts.workspace.clone(),
                        kit: opts.kit.clone(),
                        base_dir: lw.base_dir.clone(),
                        workflow: lw.name().to_owned(),
                        step: step.id.clone(),
                        cancel: opts.cancel.child_token(),
                        notifier: opts.observer.clone().map(|o| {
                            let step = step.id.clone();
                            Arc::new(move |m: &str| {
                                o(&Event::Notice {
                                    step: step.clone(),
                                    message: m.to_owned(),
                                });
                            }) as kiti_plugin::Notifier
                        }),
                    };
                    let (timeout, retries) = (step.timeout, step.retries);
                    let (backoff, observer) = (opts.retry_backoff, opts.observer.clone());
                    tracing::debug!(step = %step.id, plugin = %step.uses, "starting step");
                    tasks.spawn(async move {
                        let start = Instant::now();
                        let (r, attempts) =
                            attempt_loop(plugin, ctx, input, timeout, retries, backoff, observer)
                                .await;
                        (i, r, attempts, start.elapsed())
                    });
                }
            }
        }
        if tasks.is_empty() {
            break;
        }
        tokio::select! {
            joined = tasks.join_next() => {
                let (i, result, attempts, elapsed) = match joined.expect("tasks not empty") {
                    Ok(r) => r,
                    Err(e) => std::panic::resume_unwind(e.into_panic()),
                };
                // Record cancellation first, so it is the reported reason
                // even when a step finished because of it.
                s.check_cancelled();
                s.attempts[i] = attempts;
                s.durations[i] = elapsed;
                let hash = hashes[i].take().expect("hash recorded at spawn");
                match result {
                    Ok(out) => {
                        s.record(i, hash, Some(&out))?;
                        s.finish(i, StepStatus::Ok, Some(out));
                    }
                    Err(e) => {
                        s.record(i, hash, None)?;
                        s.finish(i, StepStatus::Failed(e.chain()), None);
                    }
                }
            }
            () = opts.cancel.cancelled(), if !s.cancelled => s.check_cancelled(),
        }
    }

    s.state.unfinished = s.status.iter().any(Option::is_none);
    s.state.save(&opts.workspace)?;

    let reason = s
        .stop
        .clone()
        .unwrap_or_else(|| "a dependency did not complete".into());
    let report_steps = steps
        .iter()
        .enumerate()
        .map(|(i, step)| StepReport {
            id: step.id.clone(),
            uses: step.uses.clone(),
            status: s.status[i]
                .clone()
                .unwrap_or_else(|| StepStatus::NotRun(reason.clone())),
            attempts: s.attempts[i],
            duration_ms: u64::try_from(s.durations[i].as_millis()).unwrap_or(u64::MAX),
            outputs: if step.confidential {
                None
            } else {
                s.outputs[i].clone()
            },
        })
        .collect();
    Ok(WorkflowReport {
        workflow: lw.name().to_owned(),
        cancelled: s.cancelled,
        steps: report_steps,
    })
}

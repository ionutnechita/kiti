// SPDX-License-Identifier: Apache-2.0
//! Engine behaviour against mock plugins.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kiti_core::Workspace;
use kiti_plugin::Registry;
use kiti_plugin::mock::Mock;
use kiti_workflow::{LoadedWorkflow, RunOptions, StateFile, StepStatus, WorkflowError, load, run};
use serde_json::json;

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn load(&self, yaml: &str, registry: &Registry) -> Result<LoadedWorkflow, WorkflowError> {
        let path = self.dir.path().join("wf.yaml");
        std::fs::write(
            &path,
            format!("apiVersion: kiti.dev/v1alpha1\nkind: Workflow\n{yaml}"),
        )
        .unwrap();
        load(&path, registry)
    }

    fn opts(&self) -> RunOptions {
        let mut o = RunOptions::new(Workspace::new(self.dir.path()));
        o.retry_backoff = Duration::from_millis(1);
        o
    }
}

fn registry(mocks: &[&Mock]) -> Registry {
    let mut r = Registry::new();
    for m in mocks {
        r.register(Arc::new((*m).clone())).unwrap();
    }
    r
}

fn status(report: &kiti_workflow::WorkflowReport, id: &str) -> StepStatus {
    report
        .steps
        .iter()
        .find(|s| s.id == id)
        .unwrap()
        .status
        .clone()
}

#[tokio::test]
async fn data_flows_and_independent_steps_run_in_parallel() {
    let f = Fixture::new();
    let a = Mock::new("t.a")
        .output(json!({"n": 2, "list": ["x"]}))
        .delay(Duration::from_secs(1));
    let b = Mock::new("t.b")
        .output(json!({"s": "hi"}))
        .delay(Duration::from_secs(1));
    let c = Mock::new("t.c");
    let reg = registry(&[&a, &b, &c]);
    let lw = f
        .load(
            r#"
metadata: {name: flow}
spec:
  steps:
    - {id: c, uses: t.c, with: {n: "{{ steps.a.outputs.n + 1 }}", list: "{{ steps.a.outputs.list }}", text: "{{ steps.b.outputs.s }}-{{ vars.who }}"}}
    - {id: a, uses: t.a}
    - {id: b, uses: t.b}
  inputs:
    who: {default: world}
"#,
            &reg,
        )
        .unwrap();
    assert_eq!(lw.levels, vec![vec![1, 2], vec![0]]);
    let start = Instant::now();
    let report = run(&lw, &reg, &f.opts()).await.unwrap();
    assert!(
        // Run one after the other, a and b would take 2s; slow CI runners
        // add a few hundred milliseconds of overhead.
        start.elapsed() < Duration::from_millis(1800),
        "{:?}",
        start.elapsed()
    );
    assert!(report.success(), "{report}");
    assert_eq!(
        c.calls(),
        [json!({"n": 3, "list": ["x"], "text": "hi-world"})]
    );
    assert_eq!(
        report.steps[0].outputs,
        Some(json!({"n": 3, "list": ["x"], "text": "hi-world"}))
    );
}

#[tokio::test]
async fn retries_only_up_to_the_limit() {
    let f = Fixture::new();
    let flaky = Mock::new("t.flaky").fail_first(2);
    let reg = registry(&[&flaky]);
    let lw = f
        .load(
            "metadata: {name: r}\nspec:\n  steps:\n    - {id: s, uses: t.flaky, retries: 2}\n",
            &reg,
        )
        .unwrap();
    let report = run(&lw, &reg, &f.opts()).await.unwrap();
    assert_eq!(status(&report, "s"), StepStatus::Ok);
    assert_eq!(report.steps[0].attempts, 3);

    let f = Fixture::new();
    let flaky = Mock::new("t.flaky").fail_first(2);
    let reg = registry(&[&flaky]);
    let lw = f
        .load(
            "metadata: {name: r}\nspec:\n  steps:\n    - {id: s, uses: t.flaky, retries: 1}\n",
            &reg,
        )
        .unwrap();
    let report = run(&lw, &reg, &f.opts()).await.unwrap();
    assert!(matches!(status(&report, "s"), StepStatus::Failed(m) if m.contains("mock")));
    assert_eq!(report.steps[0].attempts, 2);
}

#[tokio::test]
async fn fatal_errors_are_not_retried_and_stop_the_run() {
    let f = Fixture::new();
    let bad = Mock::new("t.bad").always_fail();
    let ok = Mock::new("t.ok");
    let reg = registry(&[&bad, &ok]);
    let lw = f
        .load(
            r"
metadata: {name: ff}
spec:
  concurrency: 1
  steps:
    - {id: bad, uses: t.bad, retries: 5}
    - {id: later, uses: t.ok}
    - {id: after_bad, uses: t.ok, needs: [bad]}
",
            &reg,
        )
        .unwrap();
    let report = run(&lw, &reg, &f.opts()).await.unwrap();
    assert!(!report.success());
    assert_eq!(report.steps[0].attempts, 1);
    assert!(
        matches!(status(&report, "later"), StepStatus::NotRun(r) if r.contains("`bad` failed"))
    );
    assert!(matches!(
        status(&report, "after_bad"),
        StepStatus::NotRun(_)
    ));
    assert!(ok.calls().is_empty());
    assert!(report.to_string().contains("failed: 0/3"), "{report}");
}

#[tokio::test]
async fn resumes_where_the_previous_run_stopped() {
    let f = Fixture::new();
    let yaml = r#"
metadata: {name: resume}
spec:
  inputs:
    v: {default: one}
  steps:
    - {id: first, uses: t.first, with: {v: "{{ vars.v }}"}}
    - {id: second, uses: t.second, with: {x: "{{ steps.first.outputs.v }}"}}
"#;
    let first = Mock::new("t.first");
    let broken = Mock::new("t.second").always_fail();
    let reg = registry(&[&first, &broken]);
    let report = run(&f.load(yaml, &reg).unwrap(), &reg, &f.opts())
        .await
        .unwrap();
    assert!(!report.success());

    let mut reg2 = reg.clone();
    let fixed = Mock::new("t.second");
    reg2.replace(Arc::new(fixed.clone()));
    let lw = f.load(yaml, &reg2).unwrap();
    let report = run(&lw, &reg2, &f.opts()).await.unwrap();
    assert_eq!(status(&report, "first"), StepStatus::Reused);
    assert_eq!(status(&report, "second"), StepStatus::Ok);
    assert_eq!(first.calls().len(), 1);
    assert_eq!(fixed.calls(), [json!({"x": "one"})]);

    // A changed input runs the step again; so does --fresh.
    let mut o = f.opts();
    o.vars = BTreeMap::from([("v".into(), "two".into())]);
    run(&lw, &reg2, &o).await.unwrap();
    assert_eq!(first.calls().len(), 2);
    let mut o = f.opts();
    o.vars = BTreeMap::from([("v".into(), "two".into())]);
    o.fresh = true;
    run(&lw, &reg2, &o).await.unwrap();
    assert_eq!(first.calls().len(), 3);

    let state = StateFile::load(&Workspace::new(f.dir.path()), "resume").unwrap();
    assert!(state.steps.values().all(|r| r.ok));
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &std::fs::metadata(StateFile::path(&Workspace::new(f.dir.path()), "resume"))
            .unwrap()
            .permissions(),
    );
    assert_eq!(mode & 0o777, 0o600);
}

#[tokio::test]
async fn non_reusable_plugins_always_run() {
    let f = Fixture::new();
    let probe = Mock::new("t.probe").reusable(false);
    let reg = registry(&[&probe]);
    let lw = f
        .load(
            "metadata: {name: p}\nspec:\n  steps:\n    - {id: p, uses: t.probe}\n",
            &reg,
        )
        .unwrap();
    run(&lw, &reg, &f.opts()).await.unwrap();
    let report = run(&lw, &reg, &f.opts()).await.unwrap();
    assert_eq!(status(&report, "p"), StepStatus::Ok);
    assert_eq!(probe.calls().len(), 2);
}

#[tokio::test]
async fn external_plugins_rerun_when_the_kit_changed() {
    let f = Fixture::new();
    let ext = Mock::new("t.ext").origin(kiti_plugin::PluginOrigin::External {
        path: "ext".into(),
        sha256: "0".repeat(64),
    });
    let reg = registry(&[&ext]);
    let lw = f
        .load(
            "metadata: {name: k}\nspec:\n  steps:\n    - {id: e, uses: t.ext, with: {a: 1}}\n",
            &reg,
        )
        .unwrap();
    let opts = |workers: u32| {
        let file = f.dir.path().join("kit.yaml");
        std::fs::write(
            &file,
            format!(
                "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: t}}\nspec:\n  \
                 cluster: {{provider: kind, workers: {workers}}}\n"
            ),
        )
        .unwrap();
        let mut o = f.opts();
        o.kit = Some(Arc::new(kiti_config::Loader::new().load(&file).unwrap()));
        o
    };
    for (workers, want) in [
        (1, StepStatus::Ok),
        (1, StepStatus::Reused),
        (2, StepStatus::Ok),
    ] {
        let report = run(&lw, &reg, &opts(workers)).await.unwrap();
        assert_eq!(status(&report, "e"), want, "{workers} workers");
    }
}

#[tokio::test]
async fn conditions_and_skip_propagation() {
    let f = Fixture::new();
    let m = Mock::new("t.m");
    let reg = registry(&[&m]);
    let lw = f
        .load(
            r#"
metadata: {name: skip}
spec:
  inputs:
    enabled: {default: false}
  steps:
    - {id: gated, uses: t.m, if: "vars.enabled"}
    - {id: follows, uses: t.m, needs: [gated]}
    - {id: fallback, uses: t.m, needs: [gated], if: "steps.gated.status == 'skipped'", with: {who: fallback}}
"#,
            &reg,
        )
        .unwrap();
    let report = run(&lw, &reg, &f.opts()).await.unwrap();
    assert!(report.success());
    assert_eq!(
        status(&report, "gated"),
        StepStatus::Skipped("condition is false".into())
    );
    assert_eq!(
        status(&report, "follows"),
        StepStatus::Skipped("`gated` was skipped".into())
    );
    assert_eq!(status(&report, "fallback"), StepStatus::Ok);
    assert_eq!(m.calls(), [json!({"who": "fallback"})]);
}

#[tokio::test]
async fn confidential_outputs_are_never_stored() {
    let f = Fixture::new();
    let s = Mock::new("t.secret").output(json!({"token": "hunter2"}));
    let reg = registry(&[&s]);
    let lw = f
        .load(
            "metadata: {name: conf}\nspec:\n  steps:\n    - {id: s, uses: t.secret, confidential: true}\n",
            &reg,
        )
        .unwrap();
    let report = run(&lw, &reg, &f.opts()).await.unwrap();
    assert_eq!(report.steps[0].outputs, None);
    let text =
        std::fs::read_to_string(StateFile::path(&Workspace::new(f.dir.path()), "conf")).unwrap();
    assert!(!text.contains("hunter2"), "{text}");
    assert!(!serde_json::to_string(&report).unwrap().contains("hunter2"));
    run(&lw, &reg, &f.opts()).await.unwrap();
    assert_eq!(s.calls().len(), 2);
}

#[tokio::test]
async fn timeouts_and_cancellation() {
    let f = Fixture::new();
    let slow = Mock::new("t.slow").delay(Duration::from_secs(30));
    let reg = registry(&[&slow]);
    let lw = f
        .load(
            "metadata: {name: t}\nspec:\n  steps:\n    - {id: s, uses: t.slow, timeout: 100ms}\n",
            &reg,
        )
        .unwrap();
    let report = run(&lw, &reg, &f.opts()).await.unwrap();
    assert!(matches!(status(&report, "s"), StepStatus::Failed(m) if m.contains("timed out")));

    let lw = f
        .load(
            "metadata: {name: c}\nspec:\n  steps:\n    - {id: s, uses: t.slow}\n    - {id: n, uses: t.slow, needs: [s]}\n",
            &reg,
        )
        .unwrap();
    let opts = f.opts();
    let cancel = opts.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        cancel.cancel();
    });
    let start = Instant::now();
    let report = run(&lw, &reg, &opts).await.unwrap();
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(report.cancelled && !report.success());
    assert!(matches!(status(&report, "s"), StepStatus::Failed(m) if m == "cancelled"));
    assert!(matches!(status(&report, "n"), StepStatus::NotRun(_)));
}

#[tokio::test]
async fn one_run_at_a_time_per_workflow() {
    let f = Fixture::new();
    let slow = Mock::new("t.slow").delay(Duration::from_millis(500));
    let reg = registry(&[&slow]);
    let lw = f
        .load(
            "metadata: {name: lock}\nspec:\n  steps:\n    - {id: s, uses: t.slow}\n",
            &reg,
        )
        .unwrap();
    let (o1, o2) = (f.opts(), f.opts());
    let (a, b) = tokio::join!(run(&lw, &reg, &o1), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        run(&lw, &reg, &o2).await
    });
    assert!(a.unwrap().success());
    assert!(matches!(b, Err(WorkflowError::Locked(n)) if n == "lock"));
}

#[tokio::test]
async fn inputs_are_checked_before_running() {
    let f = Fixture::new();
    let m = Mock::new("t.m");
    let reg = registry(&[&m]);
    let lw = f
        .load(
            "metadata: {name: in}\nspec:\n  inputs: {need: {}}\n  steps:\n    - {id: s, uses: t.m, with: {x: \"{{ vars.need }}\"}}\n",
            &reg,
        )
        .unwrap();
    let Err(WorkflowError::Invalid(findings)) = run(&lw, &reg, &f.opts()).await else {
        panic!("expected missing input");
    };
    assert_eq!(findings[0].code, "workflow.missing-input");
    let mut o = f.opts();
    o.vars = BTreeMap::from([("need".into(), "1".into()), ("typo".into(), "2".into())]);
    let Err(WorkflowError::Invalid(findings)) = run(&lw, &reg, &o).await else {
        panic!("expected unknown input");
    };
    assert_eq!(findings[0].code, "workflow.unknown-input");
    assert!(m.calls().is_empty());
}

#[test]
fn validation_reports_everything_at_once() {
    let f = Fixture::new();
    let reg = registry(&[&Mock::new("t.m")]);
    let Err(WorkflowError::Invalid(findings)) = f.load(
        r"
metadata: {name: Bad_Name}
spec:
  concurrency: 0
  steps:
    - {id: a, uses: t.m, needs: [b]}
    - {id: b, uses: t.m, with: {x: '{{ steps.a.outputs }}'}}
    - {id: dup, uses: t.nope}
    - {id: dup, uses: t.m}
    - {id: Upper, uses: t.m, needs: [ghost]}
    - {id: me, uses: t.m, needs: [me]}
",
        &reg,
    ) else {
        panic!("expected findings");
    };
    let mut codes: Vec<_> = findings.iter().map(|f| f.code).collect();
    codes.sort_unstable();
    assert_eq!(
        codes,
        [
            "workflow.concurrency",
            "workflow.cycle",
            "workflow.duplicate-step",
            "workflow.name",
            "workflow.self-dependency",
            "workflow.step-id",
            "workflow.unknown-dependency",
            "workflow.unknown-plugin",
        ],
        "{findings:#?}"
    );
}

#[test]
fn unknown_fields_are_rejected_with_a_path() {
    let f = Fixture::new();
    let reg = registry(&[&Mock::new("t.m")]);
    let err = f
        .load(
            "metadata: {name: x}\nspec:\n  steps:\n    - {id: a, uses: t.m, wiht: {}}\n",
            &reg,
        )
        .unwrap_err();
    assert!(err.to_string().contains("spec.steps[0]"), "{err}");
}

#[test]
fn plan_groups_and_marks_previous_results() {
    let f = Fixture::new();
    let reg = registry(&[&Mock::new("t.m")]);
    let lw = f
        .load(
            "metadata: {name: plan}\nspec:\n  steps:\n    - {id: a, uses: t.m}\n    - {id: b, uses: t.m}\n    - {id: c, uses: t.m, needs: [a, b], if: 'true'}\n",
            &reg,
        )
        .unwrap();
    let plan = kiti_workflow::plan(&lw, &f.opts()).unwrap();
    assert_eq!(plan.levels.len(), 2);
    assert_eq!(plan.levels[1][0].needs, ["a", "b"]);
    let text = plan.to_string();
    assert!(
        text.contains("group 2:\n    c  t.m  after a, b  if true"),
        "{text}"
    );
}

#[tokio::test]
async fn plugin_notices_reach_the_observer() {
    let f = Fixture::new();
    let a = Mock::new("t.a").notice("power on `bm-1`");
    let reg = registry(&[&a]);
    let lw = f
        .load(
            "metadata: {name: notice}\nspec:\n  steps:\n    - {id: a, uses: t.a}\n",
            &reg,
        )
        .unwrap();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut opts = f.opts();
    let sink = seen.clone();
    opts.observer = Some(Arc::new(move |e: &kiti_workflow::Event| {
        if let kiti_workflow::Event::Notice { step, message } = e {
            sink.lock().unwrap().push(format!("{step}: {message}"));
        }
    }));
    let report = run(&lw, &reg, &opts).await.unwrap();
    assert_eq!(status(&report, "a"), StepStatus::Ok);
    assert_eq!(*seen.lock().unwrap(), ["a: power on `bm-1`"]);
}

#[tokio::test]
async fn a_step_that_fails_before_running_is_recorded_as_failed() {
    let f = Fixture::new();
    let a = Mock::new("t.a").reusable(false);
    let reg = registry(&[&a]);
    let lw = f
        .load(
            "metadata: {name: w}\nspec:\n  inputs: {v: {default: ok}}\n  steps:\n    - {id: a, uses: t.a, with: {x: \"{{ vars.v.missing.more }}\"}}\n",
            &reg,
        )
        .unwrap();
    let report = run(&lw, &reg, &f.opts()).await.unwrap();
    assert!(matches!(status(&report, "a"), StepStatus::Failed(_)));
    assert!(a.calls().is_empty());
    let state = StateFile::load(&Workspace::new(f.dir.path()), "w").unwrap();
    assert!(!state.steps["a"].ok, "{state:?}");
}

#[tokio::test]
async fn an_interrupted_run_is_marked_until_one_finishes() {
    let f = Fixture::new();
    let a = Mock::new("t.a");
    let b = Mock::new("t.b").delay(Duration::from_secs(30));
    let reg = registry(&[&a, &b]);
    let yaml = "metadata: {name: w}\nspec:\n  steps:\n    - {id: a, uses: t.a}\n    - {id: b, uses: t.b, needs: [a]}\n";
    let lw = f.load(yaml, &reg).unwrap();
    let path = StateFile::path(&Workspace::new(f.dir.path()), "w");
    // Dropping the run is what a killed process leaves behind.
    let dropped = tokio::time::timeout(Duration::from_millis(500), run(&lw, &reg, &f.opts())).await;
    assert!(dropped.is_err());
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"unfinished\": true"), "{text}");

    let reg = registry(&[&a, &Mock::new("t.b")]);
    let lw = f.load(yaml, &reg).unwrap();
    assert!(run(&lw, &reg, &f.opts()).await.unwrap().success());
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("unfinished"), "{text}");
}

// SPDX-License-Identifier: Apache-2.0
use std::process::ExitCode;
use std::sync::Arc;

use kiti_config::Severity;
use kiti_core::Workspace;
use kiti_workflow::{Event, RunOptions, StepStatus};
use miette::IntoDiagnostic;

use crate::cli::{KitArg, Output, WorkflowCommand, WorkflowRun};

pub(crate) fn run(cmd: &WorkflowCommand, output: Output) -> miette::Result<ExitCode> {
    match cmd {
        WorkflowCommand::Validate { file } => validate(file, output),
        WorkflowCommand::Run(args) => crate::block_on(run_workflow(args, output)),
    }
}

fn validate(file: &std::path::Path, output: Output) -> miette::Result<ExitCode> {
    let wf = kiti_workflow::parse(file)?;
    let findings = kiti_workflow::validate(&wf, &kiti_plugins::builtin());
    let errors = findings
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .count();
    match output {
        Output::Json => println!(
            "{}",
            serde_json::to_string_pretty(&findings).into_diagnostic()?
        ),
        Output::Text => {
            for f in &findings {
                println!("{f}");
            }
            if errors == 0 {
                println!(
                    "{}: workflow `{}` is valid ({} steps)",
                    file.display(),
                    wf.metadata.name,
                    wf.spec.steps.len()
                );
            }
        }
    }
    Ok(if errors == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(crate::EXIT_FAILURE)
    })
}

fn progress(e: &Event) {
    match e {
        Event::Started { step, attempt } => tracing::info!(%step, attempt, "step started"),
        Event::Retrying {
            step,
            attempt,
            delay,
            error,
        } => eprintln!(
            "  ↻  {step}: attempt {attempt} failed ({error}); retrying in {}s",
            delay.as_secs_f32()
        ),
        Event::Finished { step, status } => match status {
            StepStatus::Ok => eprintln!("  ✓  {step}"),
            StepStatus::Reused => eprintln!("  ✓  {step} (reused)"),
            StepStatus::Skipped(r) => eprintln!("  -  {step} (skipped: {r})"),
            StepStatus::Failed(_) => eprintln!("  ✗  {step}"),
            StepStatus::NotRun(_) => {}
        },
    }
}

async fn run_workflow(args: &WorkflowRun, output: Output) -> miette::Result<ExitCode> {
    let registry = kiti_plugins::builtin();
    let lw = kiti_workflow::load(&args.file, &registry)?;
    let kit = match &args.kit {
        Some(file) => Some(Arc::new(crate::day0::load_valid(&KitArg {
            file: file.clone(),
        })?)),
        None => None,
    };
    let root = match &kit {
        Some(k) => k.base_dir.clone(),
        None => std::env::current_dir().into_diagnostic()?,
    };
    let mut opts = RunOptions::new(Workspace::new(root));
    opts.kit = kit;
    opts.vars = args.vars.iter().cloned().collect();
    opts.fresh = args.fresh;

    if args.dry_run {
        let plan = kiti_workflow::plan(&lw, &opts)?;
        match output {
            Output::Json => println!("{}", serde_json::to_string_pretty(&plan).into_diagnostic()?),
            Output::Text => print!("{plan}"),
        }
        return Ok(ExitCode::SUCCESS);
    }

    if output == Output::Text {
        opts.observer = Some(Arc::new(progress));
    }
    let cancel = opts.cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            eprintln!("interrupted: waiting for running steps to stop");
            cancel.cancel();
        }
    });
    let report = kiti_workflow::run(&lw, &registry, &opts).await?;
    match output {
        Output::Json => println!(
            "{}",
            serde_json::to_string_pretty(&report).into_diagnostic()?
        ),
        Output::Text => println!("\n{report}"),
    }
    Ok(if report.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(crate::EXIT_FAILURE)
    })
}

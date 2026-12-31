// SPDX-License-Identifier: Apache-2.0
use std::process::ExitCode;

use kiti_config::{Finding, LoadedKit, Loader, Severity, validate};
use miette::IntoDiagnostic;
use serde::Serialize;

use crate::cli::{KitCommand, KitFile, Output};

pub(crate) fn run(cmd: &KitCommand, output: Output) -> miette::Result<ExitCode> {
    match cmd {
        KitCommand::Validate(args) => validate_cmd(args, output),
        KitCommand::Render(args) => render_cmd(args, output),
        KitCommand::Schema => {
            let schema = kiti_api::kit_schema();
            println!(
                "{}",
                serde_json::to_string_pretty(&schema).into_diagnostic()?
            );
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn load(args: &KitFile) -> miette::Result<LoadedKit> {
    Ok(Loader::new().load(&args.file)?)
}

#[derive(Serialize)]
struct ValidateReport<'a> {
    valid: bool,
    kit: &'a str,
    sources: &'a [std::path::PathBuf],
    findings: &'a [Finding],
}

fn validate_cmd(args: &KitFile, output: Output) -> miette::Result<ExitCode> {
    let loaded = load(args)?;
    let mut findings = validate(&loaded.kit);
    // Service selections against the kit's catalogs (local files only).
    findings.extend(kiti_service::check_services(&loaded));
    findings.extend(kiti_service::check_pki(&loaded));
    // A malformed version already has its own finding.
    if !findings.iter().any(|f| f.path == "spec.cluster.version") {
        findings.extend(kiti_cluster::check_version(&loaded.kit.spec.cluster));
    }
    findings.sort_by_key(|f| std::cmp::Reverse(f.severity));
    let failing = |f: &&Finding| f.severity == Severity::Error || args.strict;
    let valid = !findings.iter().any(|f| failing(&f));

    match output {
        Output::Json => {
            let report = ValidateReport {
                valid,
                kit: &loaded.kit.metadata.name,
                sources: &loaded.sources,
                findings: &findings,
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&report).into_diagnostic()?
            );
        }
        Output::Text => {
            for f in &findings {
                println!("{f}");
            }
            let errors = findings
                .iter()
                .filter(|f| f.severity == Severity::Error)
                .count();
            let warnings = findings.len() - errors;
            println!(
                "{}: kit `{}` ({} file{}): {errors} error(s), {warnings} warning(s)",
                if valid { "ok" } else { "invalid" },
                loaded.kit.metadata.name,
                loaded.sources.len(),
                if loaded.sources.len() == 1 { "" } else { "s" },
            );
        }
    }
    Ok(if valid {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(crate::EXIT_FAILURE)
    })
}

fn render_cmd(args: &KitFile, output: Output) -> miette::Result<ExitCode> {
    let loaded = load(args)?;
    match output {
        Output::Text => print!(
            "{}",
            serde_norway::to_string(&loaded.kit).into_diagnostic()?
        ),
        Output::Json => println!(
            "{}",
            serde_json::to_string_pretty(&loaded.kit).into_diagnostic()?
        ),
    }
    Ok(ExitCode::SUCCESS)
}

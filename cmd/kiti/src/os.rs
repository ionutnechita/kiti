// SPDX-License-Identifier: Apache-2.0
use std::process::ExitCode;
use std::sync::Arc;

use miette::IntoDiagnostic;

use crate::cli::{OsCommand, Output};

pub(crate) async fn run(cmd: &OsCommand, output: Output) -> miette::Result<ExitCode> {
    // Machines without a BMC: the person running kiti powers them.
    let opts = kiti_os::OsOptions {
        operator: Some(Arc::new(|r: &kiti_os::ManualRequest| {
            eprintln!("ACTION REQUIRED: {}", r.message());
        })),
    };
    let report = match cmd {
        OsCommand::Provision(a) => {
            let loaded = crate::day0::load_valid(&a.kit)?;
            Box::pin(kiti_os::provision_with(&loaded, &a.nodes, &opts)).await?
        }
        OsCommand::Deprovision(a) => {
            let loaded = crate::day0::load_valid(&a.kit)?;
            Box::pin(kiti_os::deprovision_with(&loaded, &a.nodes, &opts)).await?
        }
    };
    match output {
        Output::Json => println!(
            "{}",
            serde_json::to_string_pretty(&report).into_diagnostic()?
        ),
        Output::Text => print!("{}", report.summary()),
    }
    Ok(ExitCode::SUCCESS)
}

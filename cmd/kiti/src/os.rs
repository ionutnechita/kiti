// SPDX-License-Identifier: Apache-2.0
use std::process::ExitCode;

use miette::IntoDiagnostic;

use crate::cli::{OsCommand, Output};

pub(crate) async fn run(cmd: &OsCommand, output: Output) -> miette::Result<ExitCode> {
    let report = match cmd {
        OsCommand::Provision(a) => {
            let loaded = crate::day0::load_valid(&a.kit)?;
            Box::pin(kiti_os::provision(&loaded, &a.nodes)).await?
        }
        OsCommand::Deprovision(a) => {
            let loaded = crate::day0::load_valid(&a.kit)?;
            Box::pin(kiti_os::deprovision(&loaded, &a.nodes)).await?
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

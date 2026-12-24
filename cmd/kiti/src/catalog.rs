// SPDX-License-Identifier: Apache-2.0
use std::process::ExitCode;

use miette::IntoDiagnostic;

use crate::cli::{CatalogCommand, Output};

pub(crate) async fn run(cmd: &CatalogCommand, output: Output) -> miette::Result<ExitCode> {
    match cmd {
        CatalogCommand::Pin {
            repo,
            chart,
            chart_version,
        } => {
            let p = kiti_service::pin_chart(repo, chart, chart_version).await?;
            match output {
                Output::Json => println!("{}", serde_json::to_string_pretty(&p).into_diagnostic()?),
                Output::Text => print!("{}", p.catalog_entry()),
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

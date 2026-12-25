// SPDX-License-Identifier: Apache-2.0
use std::process::ExitCode;
use std::sync::Arc;

use crate::cli::{OsCommand, Output};

pub(crate) async fn run(cmd: &OsCommand, output: Output) -> miette::Result<ExitCode> {
    // Machines without a BMC: the person running kiti powers them.
    let opts = kiti_os::OsOptions {
        operator: Some(Arc::new(|r: &kiti_os::ManualRequest| {
            eprintln!("ACTION REQUIRED: {}", r.message());
        })),
    };
    let report = match cmd {
        OsCommand::Provision {
            args: a,
            download_only: true,
        } => {
            let loaded = crate::day0::load_valid(&a.kit)?;
            let report = Box::pin(kiti_os::fetch(&loaded)).await?;
            match output {
                Output::Json => println!("{}", crate::redacted_json(&report)?),
                Output::Text => print!("{}", kiti_core::redact::redact(&report.summary())),
            }
            return Ok(ExitCode::SUCCESS);
        }
        OsCommand::Provision { args: a, .. } => {
            let loaded = crate::day0::load_valid(&a.kit)?;
            Box::pin(kiti_os::provision_with(&loaded, &a.nodes, &opts)).await?
        }
        OsCommand::Deprovision(a) => {
            let loaded = crate::day0::load_valid(&a.kit)?;
            Box::pin(kiti_os::deprovision_with(&loaded, &a.nodes, &opts)).await?
        }
    };
    match output {
        Output::Json => println!("{}", crate::redacted_json(&report)?),
        Output::Text => print!("{}", kiti_core::redact::redact(&report.summary())),
    }
    Ok(ExitCode::SUCCESS)
}

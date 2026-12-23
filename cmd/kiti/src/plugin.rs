// SPDX-License-Identifier: Apache-2.0
use std::process::ExitCode;

use miette::IntoDiagnostic;

use crate::cli::{Output, PluginCommand};

pub(crate) fn run(cmd: &PluginCommand, output: Output) -> miette::Result<ExitCode> {
    let registry = kiti_plugins::builtin();
    match cmd {
        PluginCommand::List => {
            let infos = registry.infos();
            match output {
                Output::Json => {
                    let list: Vec<_> = infos
                        .iter()
                        .map(|i| {
                            serde_json::json!({
                                "name": i.name, "description": i.description, "reusable": i.reusable,
                            })
                        })
                        .collect();
                    println!("{}", serde_json::to_string_pretty(&list).into_diagnostic()?);
                }
                Output::Text => {
                    let w = infos.iter().map(|i| i.name.len()).max().unwrap_or(0);
                    for i in &infos {
                        println!("{:<w$}  {}", i.name, i.description);
                    }
                }
            }
        }
        PluginCommand::Show { name } => {
            let plugin = registry.get(name).ok_or_else(|| {
                miette::miette!("no plugin named `{name}` (see `kiti plugin list`)")
            })?;
            println!(
                "{}",
                serde_json::to_string_pretty(&plugin.info()).into_diagnostic()?
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

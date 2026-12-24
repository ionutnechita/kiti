// SPDX-License-Identifier: Apache-2.0
use std::path::Path;
use std::process::ExitCode;

use kiti_plugin::{PluginInfo, PluginOrigin, Registry};
use miette::IntoDiagnostic;

use crate::cli::{Output, PluginCommand};

/// The built-in plugins, plus the external ones `workflow` declares.
fn registry(workflow: Option<&Path>) -> miette::Result<Registry> {
    let Some(file) = workflow else {
        return Ok(kiti_plugins::builtin());
    };
    let wf = kiti_workflow::parse(file)?;
    let (registry, findings) = crate::workflow::registry(file, &wf)?;
    if findings.is_empty() {
        Ok(registry)
    } else {
        Err(kiti_workflow::WorkflowError::Invalid(findings).into())
    }
}

fn source(i: &PluginInfo) -> String {
    match &i.origin {
        PluginOrigin::Builtin => "builtin".to_owned(),
        PluginOrigin::External { sha256, .. } => format!("external sha256:{}", &sha256[..12]),
    }
}

pub(crate) fn run(cmd: &PluginCommand, output: Output) -> miette::Result<ExitCode> {
    match cmd {
        PluginCommand::List { workflow } => {
            let infos = registry(workflow.as_deref())?.infos();
            match output {
                Output::Json => {
                    let list: Vec<_> = infos
                        .iter()
                        .map(|i| {
                            serde_json::json!({
                                "name": i.name, "description": i.description, "reusable": i.reusable,
                                "origin": i.origin,
                            })
                        })
                        .collect();
                    println!("{}", serde_json::to_string_pretty(&list).into_diagnostic()?);
                }
                Output::Text => {
                    let w = infos.iter().map(|i| i.name.len()).max().unwrap_or(0);
                    let sources: Vec<_> = infos.iter().map(source).collect();
                    let sw = sources.iter().map(String::len).max().unwrap_or(0);
                    for (i, s) in infos.iter().zip(&sources) {
                        println!("{:<w$}  {s:<sw$}  {}", i.name, i.description);
                    }
                }
            }
        }
        PluginCommand::Show { name, workflow } => {
            let registry = registry(workflow.as_deref())?;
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

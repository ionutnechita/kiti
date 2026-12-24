// SPDX-License-Identifier: Apache-2.0
use std::process::ExitCode;

use kiti_kind::{BuildOutcome, Kind};
use miette::IntoDiagnostic;

use crate::cli::{ClusterCommand, Output};

pub(crate) async fn run(cmd: &ClusterCommand, output: Output) -> miette::Result<ExitCode> {
    match cmd {
        ClusterCommand::Build(kit) => {
            let loaded = crate::day0::load_valid(kit)?;
            let kind = Kind::for_kit(&loaded)?;
            let access = kiti_day0::registry_access(&loaded)?;
            let report = kind.build(&access).await?;
            match output {
                Output::Json => println!(
                    "{}",
                    serde_json::to_string_pretty(&report).into_diagnostic()?
                ),
                Output::Text => {
                    let what = match report.outcome {
                        BuildOutcome::Created => "created",
                        BuildOutcome::Unchanged => "unchanged",
                    };
                    println!(
                        "cluster `{}` {what}: {} control plane(s), {} worker(s), {}",
                        report.cluster, report.control_planes, report.workers, report.node_image
                    );
                    println!("kubeconfig: {}", report.kubeconfig.display());
                    println!("images pull through {}", access.host);
                }
            }
        }
        ClusterCommand::Remove(kit) => {
            let loaded = crate::day0::load_valid(kit)?;
            let kind = Kind::for_kit(&loaded)?;
            let existed = kind.remove().await?;
            match output {
                Output::Json => println!(
                    "{}",
                    serde_json::json!({"cluster": kind.name(), "removed": existed})
                ),
                Output::Text if existed => println!("cluster `{}` removed", kind.name()),
                Output::Text => println!("cluster `{}` does not exist; nothing to do", kind.name()),
            }
        }
        ClusterCommand::Kubeconfig(kit) => {
            let loaded = crate::day0::load_valid(kit)?;
            println!("{}", Kind::for_kit(&loaded)?.kubeconfig().display());
        }
    }
    Ok(ExitCode::SUCCESS)
}

// SPDX-License-Identifier: Apache-2.0
use std::process::ExitCode;

use kiti_cluster::Options;
use kiti_nodes::{ClusterReport, UnknownHosts};
use miette::IntoDiagnostic;

use crate::cli::{ClusterArgs, ClusterCommand, Output};

fn options(args: &ClusterArgs) -> Options {
    Options {
        unknown_hosts: if args.accept_new_host_keys {
            UnknownHosts::AcceptNew
        } else {
            UnknownHosts::Reject
        },
    }
}

fn print(report: &ClusterReport, output: Output) -> miette::Result<()> {
    match output {
        Output::Json => println!(
            "{}",
            serde_json::to_string_pretty(report).into_diagnostic()?
        ),
        Output::Text => {
            print!("{}", report.summary());
            if let Some(k) = &report.kubeconfig {
                println!("kubeconfig: {}", k.display());
            }
        }
    }
    Ok(())
}

pub(crate) async fn run(cmd: &ClusterCommand, output: Output) -> miette::Result<ExitCode> {
    match cmd {
        ClusterCommand::Build(args) => {
            let loaded = crate::day0::load_valid(&args.kit)?;
            print(&kiti_cluster::build(&loaded, options(args)).await?, output)?;
        }
        ClusterCommand::Join { args, nodes } => {
            let loaded = crate::day0::load_valid(&args.kit)?;
            print(
                &kiti_cluster::join(&loaded, nodes, options(args)).await?,
                output,
            )?;
        }
        ClusterCommand::Remove { args, nodes } => {
            let loaded = crate::day0::load_valid(&args.kit)?;
            print(
                &kiti_cluster::remove(&loaded, nodes, options(args)).await?,
                output,
            )?;
        }
        ClusterCommand::Kubeconfig(kit) => {
            let loaded = crate::day0::load_valid(kit)?;
            println!("{}", kiti_cluster::kubeconfig_path(&loaded).display());
        }
    }
    Ok(ExitCode::SUCCESS)
}

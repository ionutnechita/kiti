// SPDX-License-Identifier: Apache-2.0
use std::process::ExitCode;

use miette::IntoDiagnostic;
use serde::Serialize;

use crate::cli::{Output, ServiceCommand};

fn json<T: Serialize>(v: &T) -> miette::Result<()> {
    println!("{}", serde_json::to_string_pretty(v).into_diagnostic()?);
    Ok(())
}

pub(crate) async fn run(cmd: &ServiceCommand, output: Output) -> miette::Result<ExitCode> {
    match cmd {
        ServiceCommand::List(kit) => {
            let loaded = crate::day0::load_valid(kit)?;
            let list = kiti_service::list(&loaded).await?;
            if output == Output::Json {
                return json(&list).map(|()| ExitCode::SUCCESS);
            }
            let w = list.iter().map(|s| s.name.len()).max().unwrap_or(0);
            println!(
                "{:<w$}  {:<10}  {:<9}  {:<9}  NAMESPACE",
                "NAME", "VERSION", "SELECTED", "INSTALLED"
            );
            for s in &list {
                let installed = match s.installed {
                    Some(true) => "yes",
                    Some(false) => "no",
                    None => "?",
                };
                let selected = if s.selected { "yes" } else { "no" };
                println!(
                    "{:<w$}  {:<10}  {selected:<9}  {installed:<9}  {}",
                    s.name, s.version, s.namespace
                );
            }
        }
        ServiceCommand::Build(kit) => {
            let loaded = crate::day0::load_valid(kit)?;
            let report = kiti_service::build(&loaded).await?;
            if output == Output::Json {
                return json(&report).map(|()| ExitCode::SUCCESS);
            }
            for b in &report {
                let copied: u64 = b.images.iter().map(|i| i.bytes_copied).sum();
                let fresh = b.images.iter().filter(|i| !i.up_to_date).count();
                #[expect(clippy::cast_precision_loss, reason = "display only")]
                let mib = copied as f64 / 1_048_576.0;
                println!(
                    "{} {}: {} objects, {} images ({fresh} copied, {mib:.1} MiB)",
                    b.service,
                    b.version,
                    b.objects,
                    b.images.len()
                );
                for i in &b.images {
                    println!("  {} -> {}", i.source, i.target);
                }
            }
        }
        ServiceCommand::Deploy { kit, dry_run } => {
            let loaded = crate::day0::load_valid(kit)?;
            let kc = kiti_service::kubeconfig_path(&loaded);
            let cancel = kiti_kube::CancellationToken::new();
            let c = cancel.clone();
            tokio::spawn(async move {
                if tokio::signal::ctrl_c().await.is_ok() {
                    c.cancel();
                }
            });
            let report = kiti_service::deploy(&loaded, &kc, *dry_run, Some(cancel)).await?;
            if output == Output::Json {
                return json(&report).map(|()| ExitCode::SUCCESS);
            }
            for d in &report.deployed {
                let state = if *dry_run {
                    "validated"
                } else if d.ready {
                    "ready"
                } else {
                    "applied"
                };
                println!(
                    "{} {} ({}): {state}; {} created, {} configured, {} unchanged, {} pruned",
                    d.service,
                    d.version,
                    d.namespace,
                    d.created,
                    d.configured,
                    d.unchanged,
                    d.pruned
                );
            }
            for r in &report.removed {
                println!("{r}: removed (no longer selected)");
            }
        }
        ServiceCommand::Remove { kit, name } => {
            let loaded = crate::day0::load_valid(kit)?;
            let n = kiti_service::remove(&kiti_service::kubeconfig_path(&loaded), name).await?;
            match output {
                Output::Json => json(&serde_json::json!({"service": name, "deleted": n}))?,
                Output::Text if n == 0 => println!("{name}: not installed; nothing to do"),
                Output::Text => println!("{name}: removed ({n} objects)"),
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

// SPDX-License-Identifier: Apache-2.0
use std::process::ExitCode;

use kiti_nodes::UnknownHosts;
use serde::Serialize;

use crate::cli::{Output, ServiceCommand};

fn json<T: Serialize>(v: &T) -> miette::Result<()> {
    println!("{}", crate::redacted_json(v)?);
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
                    Some(true) if s.incomplete => "partly",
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
            let version = kiti_cluster::kubernetes_version(&loaded.kit.spec.cluster)?;
            let report = kiti_plugins::with_node_mirrors(
                &loaded,
                kiti_service::build(&loaded, version.as_deref(), UnknownHosts::Reject),
            )
            .await?;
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
            let cancel = kiti_kube::CancellationToken::new();
            let c = cancel.clone();
            tokio::spawn(async move {
                if tokio::signal::ctrl_c().await.is_ok() {
                    c.cancel();
                }
            });
            let report = kiti_service::deploy(&loaded, *dry_run, Some(cancel)).await?;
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
                if let Some(c) = &d.changes {
                    print_objects("create", &c.create);
                    print_objects("configure", &c.configure);
                    print_objects("delete", &c.prune);
                    for u in &c.unchecked {
                        // It may quote the API server.
                        let reason = kiti_core::redact::redact(&u.reason);
                        println!("  not checked {} ({reason})", u.object);
                    }
                }
            }
            if let Some(removals) = &report.removals {
                for r in removals {
                    println!(
                        "{}: would be removed (no longer selected); {} deleted",
                        r.service,
                        r.delete.len()
                    );
                    print_objects("delete", &r.delete);
                }
            } else {
                for r in &report.removed {
                    println!("{r}: removed (no longer selected)");
                }
            }
            for (service, objects) in &report.kept {
                if *dry_run {
                    for k in objects {
                        println!("{service}: would stay: {} ({})", k.object, k.reason);
                    }
                } else {
                    print_kept(service, objects);
                }
            }
            for note in &report.notes {
                println!("note: {note}");
            }
        }
        ServiceCommand::Remove { kit, name } => {
            let loaded = crate::day0::load_valid(kit)?;
            let removal = kiti_service::remove(&loaded, name).await?;
            match (output, removal) {
                (Output::Json, r) => {
                    let (deleted, kept) = r.map_or_else(Default::default, |r| (r.deleted, r.kept));
                    json(&serde_json::json!({"service": name, "deleted": deleted, "kept": kept}))?;
                }
                (Output::Text, None) => println!("{name}: not installed; nothing to do"),
                (Output::Text, Some(r)) => {
                    println!("{name}: removed ({} objects)", r.deleted);
                    print_kept(name, &r.kept);
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn print_objects(what: &str, objects: &[kiti_kube::ObjectRef]) {
    for o in objects {
        println!("  {what} {o}");
    }
}

fn print_kept(service: &str, objects: &[kiti_service::KeptObject]) {
    for k in objects {
        println!(
            "{service}: left in the cluster: {} ({})",
            k.object, k.reason
        );
    }
}

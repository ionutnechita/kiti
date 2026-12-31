// SPDX-License-Identifier: Apache-2.0
use std::path::PathBuf;
use std::process::ExitCode;

use kiti_cluster::Options;
use kiti_nodes::{ClusterReport, UnknownHosts};
use miette::IntoDiagnostic;

use crate::cli::{ClusterArgs, ClusterCommand, KubeconfigArgs, Output};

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
        Output::Json => println!("{}", crate::redacted_json(report)?),
        Output::Text => {
            print!("{}", kiti_core::redact::redact(&report.summary()));
            if let Some(k) = &report.kubeconfig {
                println!("kubeconfig: {}", k.display());
            }
        }
    }
    Ok(())
}

pub(crate) async fn run(cmd: &ClusterCommand, output: Output) -> miette::Result<ExitCode> {
    match cmd {
        ClusterCommand::Build {
            args,
            download_only: true,
        } => {
            let loaded = crate::day0::load_valid(&args.kit)?;
            let r = kiti_cluster::fetch(&loaded).await?;
            match output {
                Output::Json => println!("{}", crate::redacted_json(&r)?),
                Output::Text => {
                    for i in &r.images {
                        let note = if i.up_to_date { " (up to date)" } else { "" };
                        println!("{} -> {}{note}", i.source, i.target);
                    }
                    println!(
                        "{}: artifacts cached, {} image(s) mirrored",
                        r.provider,
                        r.images.len()
                    );
                }
            }
        }
        ClusterCommand::Build { args, .. } => {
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
        ClusterCommand::Snapshot { args, to } => {
            let loaded = crate::day0::load_valid(&args.kit)?;
            let r = kiti_cluster::snapshot(&loaded, to.as_deref(), options(args)).await?;
            match output {
                Output::Json => println!("{}", crate::redacted_json(&r)?),
                Output::Text => {
                    println!("{}", r.path.display());
                    let revision = r.info.revision.map(|r| format!(", revision {r}"));
                    println!(
                        "  {} {} on {}, {} bytes{}",
                        r.info.provider,
                        r.info.version,
                        r.info.node,
                        r.info.size,
                        revision.unwrap_or_default()
                    );
                    println!("  sha256:{}", r.info.sha256);
                    println!("  it holds every Secret of the cluster: keep it private");
                }
            }
        }
        ClusterCommand::Restore {
            args,
            snapshot,
            force,
            other_cluster,
        } => {
            let loaded = crate::day0::load_valid(&args.kit)?;
            let restore = kiti_cluster::RestoreOptions {
                force: *force,
                other_cluster: *other_cluster,
            };
            let r = kiti_cluster::restore(&loaded, snapshot, restore, options(args)).await?;
            match output {
                Output::Json => println!("{}", crate::redacted_json(&r)?),
                Output::Text => {
                    println!(
                        "cluster `{}` restored from {} on {}",
                        r.cluster,
                        r.snapshot.display(),
                        r.node
                    );
                    if let Some(p) = &r.previous {
                        println!(
                            "  the etcd data from before is in {p} on {}: delete it once all is well",
                            r.node
                        );
                    }
                    println!("  nodes and pods settle within a few minutes: see `kiti status`");
                }
            }
        }
        ClusterCommand::Kubeconfig(args) => kubeconfig(args, output)?,
        ClusterCommand::JoinCommand(args) => {
            let loaded = crate::day0::load_valid(&args.kit)?;
            let ttl = std::time::Duration::from_hours(u64::from(args.ttl_hours));
            let opts = Options {
                unknown_hosts: if args.accept_new_host_keys {
                    UnknownHosts::AcceptNew
                } else {
                    UnknownHosts::Reject
                },
            };
            let j = kiti_cluster::join_command(
                &loaded,
                args.node.as_deref(),
                ttl,
                args.control_plane,
                opts,
            )
            .await?;
            for w in &j.warnings {
                tracing::warn!("{w}");
            }
            match output {
                Output::Json => println!("{}", serde_json::to_string_pretty(&j).into_diagnostic()?),
                Output::Text => print!("{}", j.script()),
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The file `--merge` writes: the first entry of `$KUBECONFIG`, else
/// `~/.kube/config`.
fn merge_target() -> miette::Result<PathBuf> {
    if let Some(first) = std::env::var_os("KUBECONFIG")
        .as_ref()
        .and_then(|v| std::env::split_paths(v).find(|p| !p.as_os_str().is_empty()))
    {
        return Ok(first);
    }
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .ok_or_else(|| miette::miette!("neither KUBECONFIG nor HOME is set"))?;
    Ok(PathBuf::from(home).join(".kube").join("config"))
}

fn kubeconfig(args: &KubeconfigArgs, output: Output) -> miette::Result<()> {
    let loaded = crate::day0::load_valid(&args.kit)?;
    let context = kiti_cluster::kubeconfig::entry_name(&loaded.kit.metadata.name);
    let (path, action) = if let Some(p) = &args.export {
        let doc = kiti_cluster::kubeconfig_for_export(&loaded)?;
        kiti_cluster::kubeconfig::export(p, &doc)?;
        (p.clone(), "exported")
    } else if args.merge {
        let doc = kiti_cluster::kubeconfig_for_export(&loaded)?;
        let p = merge_target()?;
        kiti_cluster::kubeconfig::merge_into(&p, &doc)?;
        (p, "merged")
    } else {
        let access = kiti_service::ClusterAccess::for_kit(&loaded);
        match output {
            Output::Json => println!(
                "{}",
                serde_json::json!({"kubeconfig": access.describe(), "context": access.context()})
            ),
            Output::Text => println!("{}", access.describe()),
        }
        return Ok(());
    };
    match output {
        Output::Json => println!(
            "{}",
            serde_json::json!({"kubeconfig": path, "context": context, "action": action})
        ),
        Output::Text => println!("{action} context {context} into {}", path.display()),
    }
    Ok(())
}

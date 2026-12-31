// SPDX-License-Identifier: Apache-2.0
use std::process::ExitCode;

use kiti_plugins::pki::{self, RotateAction};

use crate::cli::{Output, PkiCommand};
use crate::day0::load_valid;

pub(crate) async fn run(cmd: &PkiCommand, output: Output) -> miette::Result<ExitCode> {
    match cmd {
        PkiCommand::List(kit) => {
            let rows = pki::list(&load_valid(kit)?)?;
            match output {
                Output::Json => {
                    println!("{}", crate::redacted_json(&rows)?);
                }
                Output::Text if rows.is_empty() => println!("no certificates: run `kiti init`"),
                Output::Text => {
                    for r in &rows {
                        let signer = match r.signed_by {
                            Some(g) => format!("signed by {g} CA"),
                            None if r.is_ca => match r.path_len {
                                Some(n) => format!("CA, path length {n}"),
                                None => "CA".into(),
                            },
                            None => "signed by another CA".into(),
                        };
                        println!(
                            "{:<16} {:<8} {}  {signer}  expires {}",
                            r.name, r.generation, r.subject, r.not_after
                        );
                        if !r.sans.is_empty() {
                            println!("{:<25} SANs {}", "", r.sans.join(", "));
                        }
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        PkiCommand::Rotate {
            kit,
            ca,
            finish,
            force,
        } => {
            let action = match (*ca, *finish) {
                (_, true) => RotateAction::Finish,
                (true, false) => RotateAction::Ca,
                (false, false) => RotateAction::Leaves,
            };
            let report = pki::rotate(&load_valid(kit)?, action, *force).await?;
            match output {
                Output::Json => println!("{}", crate::redacted_json(&report)?),
                Output::Text => {
                    if let Some(s) = &report.ca_spki_sha256 {
                        println!("CA           {s}");
                    }
                    if report.rotating && !report.previous_ca_trusted {
                        println!(
                            "rotation     in progress (the previous CA is not trusted any more)"
                        );
                    } else if report.rotating {
                        println!("rotation     in progress (previous generation kept and trusted)");
                    }
                    if !report.reissued.is_empty() {
                        println!("reissued     {}", report.reissued.join(", "));
                    }
                    if !report.pending.is_empty() {
                        println!("pending      {}", report.pending.join(", "));
                    }
                    if report.registry_restarted {
                        println!("registry     restarted with its new certificate");
                    }
                    for s in &report.next_steps {
                        println!("next         {s}");
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

// SPDX-License-Identifier: Apache-2.0
use std::process::ExitCode;

use kiti_api::v1alpha1::RegistryBackend;
use kiti_core::Workspace;
use kiti_pki::{Generation, Pki};
use miette::IntoDiagnostic;
use secrecy::ExposeSecret;
use serde::Serialize;

use crate::cli::{Output, PkiCommand};
use crate::day0::load_valid;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CertRow {
    name: String,
    /// `current`, or `previous` during a rotation.
    generation: &'static str,
    path: std::path::PathBuf,
    subject: String,
    issuer: String,
    /// `current` or `previous` CA of the store; `null` for the CAs.
    signed_by: Option<&'static str>,
    not_after: String,
    sans: Vec<String>,
    is_ca: bool,
    path_len: Option<u32>,
    spki_sha256: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RotateReport {
    /// `leaves`, `ca` or `finish`.
    action: &'static str,
    ca_spki_sha256: Option<String>,
    /// Whether a rotation is in progress (the previous generation is kept
    /// and its CA trusted).
    rotating: bool,
    /// Bundles reissued by this command.
    reissued: Vec<String>,
    /// Bundles reissued when what uses them is next deployed.
    pending: Vec<String>,
    registry_restarted: bool,
    next_steps: Vec<String>,
}

fn generation(g: Generation) -> &'static str {
    match g {
        Generation::Current => "current",
        Generation::Previous => "previous",
    }
}

/// The command that redeploys what uses bundle `name`.
fn redeploy_hint(name: &str) -> String {
    let how = match name {
        "registry" => "`kiti init`",
        kiti_service::ISSUER_BUNDLE => "`kiti service deploy`",
        "ironic" => "`kiti os provision` / `kiti cluster build`",
        _ => "the command that deploys it",
    };
    format!("`{name}` is reissued by {how}")
}

pub(crate) async fn run(cmd: &PkiCommand, output: Output) -> miette::Result<ExitCode> {
    match cmd {
        PkiCommand::List(kit) => {
            let loaded = load_valid(kit)?;
            let pki = Pki::for_workspace(&Workspace::new(&loaded.base_dir));
            let rows: Vec<CertRow> = pki
                .list()?
                .into_iter()
                .map(|c| CertRow {
                    name: c.name,
                    generation: generation(c.generation),
                    path: c.path,
                    subject: c.info.subject,
                    issuer: c.info.issuer,
                    signed_by: c.signed_by.map(generation),
                    not_after: c.info.not_after.to_string(),
                    sans: c.info.sans,
                    is_ca: c.info.is_ca,
                    path_len: c.info.path_len,
                    spki_sha256: c.info.spki_sha256,
                })
                .collect();
            match output {
                Output::Json => {
                    println!("{}", serde_json::to_string_pretty(&rows).into_diagnostic()?);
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
            let loaded = load_valid(kit)?;
            let pki = Pki::for_workspace(&Workspace::new(&loaded.base_dir));
            if pki.load_ca()?.is_none() {
                miette::bail!("the workspace has no CA yet: run `kiti init` first");
            }
            let report = if *finish {
                let had = pki.finish_rotation(*force)?;
                RotateReport {
                    action: "finish",
                    ca_spki_sha256: pki.load_ca()?.map(|c| c.spki_sha256()).transpose()?,
                    rotating: false,
                    reissued: Vec::new(),
                    pending: Vec::new(),
                    registry_restarted: false,
                    next_steps: if had {
                        vec!["run `kiti cluster build` so nodes drop the previous CA".into()]
                    } else {
                        vec!["no rotation was in progress".into()]
                    },
                }
            } else {
                let mut next = Vec::new();
                let bundles = if *ca {
                    let import = match &loaded.kit.spec.host.pki.ca {
                        Some(pair) => Some(kiti_day0::read_pair(&loaded, pair)?),
                        None => None,
                    };
                    let import = import
                        .as_ref()
                        .map(|(c, k)| (c.as_str(), k.expose_secret()));
                    pki.rotate_ca_to(&kiti_day0::ca_options(&loaded), import)?;
                    next.push(
                        "first run `kiti cluster build` so every node trusts the new CA \
                         (the previous one stays trusted meanwhile)"
                            .into(),
                    );
                    pki.pending()?
                } else {
                    pki.rotate_leaves()?
                };
                // With a new CA the registry waits for `kiti init`: nodes
                // must trust the new CA (`kiti cluster build`) first.
                let restart = !*ca && loaded.kit.spec.registry.backend != RegistryBackend::External;
                if restart {
                    kiti_day0::init(&loaded, &kiti_day0::InitOptions::default()).await?;
                }
                let pending = pki.pending()?;
                next.extend(pending.iter().map(|n| redeploy_hint(n)));
                next.push("then `kiti pki rotate --finish`".into());
                RotateReport {
                    action: if *ca { "ca" } else { "leaves" },
                    ca_spki_sha256: pki.load_ca()?.map(|c| c.spki_sha256()).transpose()?,
                    rotating: pki.rotating(),
                    reissued: bundles
                        .into_iter()
                        .filter(|b| !pending.contains(b))
                        .collect(),
                    pending,
                    registry_restarted: restart,
                    next_steps: next,
                }
            };
            match output {
                Output::Json => println!(
                    "{}",
                    serde_json::to_string_pretty(&report).into_diagnostic()?
                ),
                Output::Text => {
                    if let Some(s) = &report.ca_spki_sha256 {
                        println!("CA           {s}");
                    }
                    if report.rotating {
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

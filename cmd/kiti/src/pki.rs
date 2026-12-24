// SPDX-License-Identifier: Apache-2.0
use std::process::ExitCode;

use kiti_api::v1alpha1::RegistryBackend;
use kiti_core::Workspace;
use kiti_pki::Pki;
use miette::IntoDiagnostic;
use secrecy::ExposeSecret;
use serde::Serialize;

use crate::cli::{Output, PkiCommand};
use crate::day0::load_valid;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CertRow {
    name: String,
    path: std::path::PathBuf,
    subject: String,
    issuer: String,
    not_after: String,
    sans: Vec<String>,
    is_ca: bool,
    spki_sha256: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RotateReport {
    /// `leaves`, `ca` or `finish`.
    action: &'static str,
    ca_spki_sha256: Option<String>,
    /// Whether the previous CA is still trusted.
    previous_ca_trusted: bool,
    reissued: Vec<String>,
    registry_restarted: bool,
    next_steps: Vec<String>,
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
                    path: c.path,
                    subject: c.info.subject,
                    issuer: c.info.issuer,
                    not_after: c.info.not_after.to_string(),
                    sans: c.info.sans,
                    is_ca: c.info.is_ca,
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
                        println!("{:<14} {}  expires {}", r.name, r.subject, r.not_after);
                        if !r.sans.is_empty() {
                            println!("{:<14} SANs {}", "", r.sans.join(", "));
                        }
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        PkiCommand::Rotate { kit, ca, finish } => {
            let loaded = load_valid(kit)?;
            let pki = Pki::for_workspace(&Workspace::new(&loaded.base_dir));
            if pki.load_ca()?.is_none() {
                miette::bail!("the workspace has no CA yet: run `kiti init` first");
            }
            let report = if *finish {
                let had = pki.forget_previous_ca()?;
                RotateReport {
                    action: "finish",
                    ca_spki_sha256: pki.load_ca()?.map(|c| c.spki_sha256()).transpose()?,
                    previous_ca_trusted: false,
                    reissued: Vec::new(),
                    registry_restarted: false,
                    next_steps: if had {
                        vec!["run `kiti cluster build` so nodes drop the previous CA".into()]
                    } else {
                        vec!["no rotation was in progress".into()]
                    },
                }
            } else {
                let mut next = Vec::new();
                if *ca {
                    let import = match &loaded.kit.spec.host.pki.ca {
                        Some(pair) => Some(kiti_day0::read_pair(&loaded, pair)?),
                        None => None,
                    };
                    let import = import
                        .as_ref()
                        .map(|(c, k)| (c.as_str(), k.expose_secret()));
                    pki.rotate_ca_to(&kiti_day0::ca_options(&loaded), import)?;
                    next.push(
                        "run `kiti cluster build` so every node trusts the new CA \
                         (the previous one stays trusted meanwhile)"
                            .into(),
                    );
                    next.push(
                        "re-run `kiti os provision` / `kiti cluster build` on bare metal \
                         to restart Ironic with its new certificate"
                            .into(),
                    );
                    next.push("then `kiti pki rotate --finish`".into());
                }
                let reissued = pki.reissue_leaves()?;
                let restart = loaded.kit.spec.registry.backend != RegistryBackend::External;
                if restart {
                    kiti_day0::init(&loaded, &kiti_day0::InitOptions::default()).await?;
                }
                RotateReport {
                    action: if *ca { "ca" } else { "leaves" },
                    ca_spki_sha256: pki.load_ca()?.map(|c| c.spki_sha256()).transpose()?,
                    previous_ca_trusted: pki.previous_ca()?.is_some(),
                    reissued,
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
                    if report.previous_ca_trusted {
                        println!("previous CA  still trusted (rotation in progress)");
                    }
                    if !report.reissued.is_empty() {
                        println!("reissued     {}", report.reissued.join(", "));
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

// SPDX-License-Identifier: Apache-2.0
use std::process::ExitCode;

use kiti_config::{Loader, Severity, validate};
use miette::IntoDiagnostic;

use crate::cli::{ImageCommand, KitArg, Output};

/// Load a kit and refuse to act on one with validation errors.
pub(crate) fn load_valid(arg: &KitArg) -> miette::Result<kiti_config::LoadedKit> {
    let loaded = Loader::new().load(&arg.file)?;
    let findings = validate(&loaded.kit);
    for f in &findings {
        if f.severity == Severity::Warning {
            tracing::warn!("{f}");
        }
    }
    let errors: Vec<_> = findings
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .collect();
    if !errors.is_empty() {
        let list = errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        miette::bail!("kit `{}` is invalid:\n{list}", arg.file.display());
    }
    Ok(loaded)
}

pub(crate) async fn init(arg: &KitArg, output: Output) -> miette::Result<ExitCode> {
    let loaded = load_valid(arg)?;
    let report = kiti_day0::init(&loaded, &kiti_day0::InitOptions::default()).await?;
    match output {
        Output::Json => println!(
            "{}",
            serde_json::to_string_pretty(&report).into_diagnostic()?
        ),
        Output::Text => {
            println!("kit         {}", report.kit);
            println!(
                "workspace   {} (id {})",
                report.workspace.display(),
                report.workspace_id
            );
            println!("host        {}", report.host_address);
            println!(
                "CA          {} ({})",
                report.ca_certificate.display(),
                report.ca_spki_sha256
            );
            let r = &report.registry;
            println!(
                "registry    {} [{}] user `{}`",
                r.url, r.backend, r.username
            );
            if let (Some(c), Some(a)) = (&r.container, &r.action) {
                println!("            container {c}: {a}");
            }
            if let Some(p) = &r.password_file {
                println!("            password in {}", p.display());
            }
            println!("ready");
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub(crate) async fn deinit(
    arg: &KitArg,
    purge: bool,
    force: bool,
    output: Output,
) -> miette::Result<ExitCode> {
    // Deinit must work on a kit that no longer validates, so load only.
    let loaded = Loader::new().load(&arg.file)?;
    let report =
        kiti_day0::deinit_with(&loaded, &kiti_day0::DeinitOptions { purge, force }).await?;
    match output {
        Output::Json => println!(
            "{}",
            serde_json::to_string_pretty(&report).into_diagnostic()?
        ),
        Output::Text => {
            for c in &report.removed_containers {
                println!("removed container {c}");
            }
            if let Some(p) = &report.purged {
                println!("purged {}", p.display());
            }
            if report.removed_containers.is_empty() && report.purged.is_none() {
                println!("nothing to do");
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub(crate) async fn image(cmd: &ImageCommand, output: Output) -> miette::Result<ExitCode> {
    let ImageCommand::Import { kit, files, name } = cmd;
    let loaded = load_valid(kit)?;
    let access = kiti_day0::registry_access(&loaded)?;
    let opts = kiti_day0::ImportOptions { name: name.clone() };
    let images = kiti_day0::import_archives(&loaded, &access, files, &opts).await?;
    match output {
        Output::Json => println!(
            "{}",
            serde_json::to_string_pretty(&images).into_diagnostic()?
        ),
        Output::Text => {
            for i in &images {
                println!("{} -> {} ({})", i.source, i.target, i.digest);
            }
            println!("imported {} image(s)", images.len());
        }
    }
    Ok(ExitCode::SUCCESS)
}

// SPDX-License-Identifier: Apache-2.0
use std::process::ExitCode;

use crate::cli::{ArtifactCommand, Output};
use crate::day0::load_valid;

pub(crate) async fn run(cmd: &ArtifactCommand, output: Output) -> miette::Result<ExitCode> {
    match cmd {
        ArtifactCommand::Push { kit, path, name } => {
            let access = kiti_day0::registry_access(&load_valid(kit)?)?;
            let title = path.file_name().and_then(|n| n.to_str());
            let p = kiti_day0::push_artifact(&access, path, title, name).await?;
            match output {
                Output::Json => println!("{}", crate::redacted_json(&p)?),
                Output::Text => println!(
                    "{} -> {} ({}){}",
                    path.display(),
                    p.target,
                    p.digest,
                    if p.up_to_date { ", unchanged" } else { "" }
                ),
            }
        }
        ArtifactCommand::Pull {
            kit,
            name,
            to,
            force,
        } => {
            let access = kiti_day0::registry_access(&load_valid(kit)?)?;
            let p = kiti_day0::pull_artifact(&access, name, to, *force).await?;
            match output {
                Output::Json => println!("{}", crate::redacted_json(&p)?),
                Output::Text => println!("{} -> {} ({})", p.source, p.path.display(), p.digest),
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

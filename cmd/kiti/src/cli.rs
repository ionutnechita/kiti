// SPDX-License-Identifier: Apache-2.0
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

/// kiti — kit integrator.
///
/// Declarative edge Kubernetes: OS provisioning, cluster deployment,
/// offline artifact mirroring and service lifecycle from one kit file.
#[derive(Debug, Parser)]
#[command(name = "kiti", version, propagate_version = true, max_term_width = 100)]
pub(crate) struct Cli {
    /// Increase log verbosity (-v info, -vv debug, -vvv trace).
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    pub verbose: u8,

    /// Only log errors.
    #[arg(short, long, global = true, conflicts_with = "verbose")]
    pub quiet: bool,

    /// Output format for command results.
    #[arg(short, long, value_enum, default_value_t = Output::Text, global = true)]
    pub output: Output,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum Output {
    Text,
    Json,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Prepare the Day-0 host: workspace, PKI and local registry.
    Init(KitArg),

    /// Remove what `init` started on the Day-0 host.
    Deinit {
        #[command(flatten)]
        kit: KitArg,
        /// Also delete the workspace state (PKI, registry data, secrets).
        #[arg(long)]
        purge: bool,
    },

    /// Run executor specs on the Day-0 host and the kit's nodes.
    #[command(subcommand)]
    Exec(ExecCommand),

    /// Work with kit files.
    #[command(subcommand)]
    Kit(KitCommand),

    /// Print version information.
    Version,

    /// Generate shell completions.
    Completion {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum KitCommand {
    /// Load a kit (with imports) and report every problem found.
    Validate(KitFile),

    /// Print the fully merged kit, secrets redacted.
    Render(KitFile),

    /// Print the JSON Schema of the kit format.
    Schema,
}

#[derive(Debug, Args)]
pub(crate) struct KitArg {
    /// Path to the kit file.
    #[arg(short = 'k', long = "kit", default_value = "kit.yaml")]
    pub file: PathBuf,
}

#[derive(Debug, Subcommand)]
pub(crate) enum ExecCommand {
    /// Run an executor spec.
    Run(ExecRun),
}

#[derive(Debug, Args)]
pub(crate) struct ExecRun {
    /// Executor spec file.
    pub spec: PathBuf,

    #[command(flatten)]
    pub kit: KitArg,

    /// Render and show the commands without running anything or connecting.
    #[arg(long)]
    pub dry_run: bool,

    /// Template variable, `name=value` (repeatable). Available as `vars.name`.
    #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_var)]
    pub vars: Vec<(String, String)>,

    /// Trust and record SSH host keys of nodes not yet in `known_hosts`
    /// (a changed key is still rejected).
    #[arg(long)]
    pub accept_new_host_keys: bool,
}

fn parse_var(s: &str) -> Result<(String, String), String> {
    s.split_once('=')
        .filter(|(k, _)| !k.is_empty())
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .ok_or_else(|| format!("expected NAME=VALUE, got `{s}`"))
}

#[derive(Debug, Args)]
pub(crate) struct KitFile {
    /// Path to the kit file.
    #[arg(default_value = "kit.yaml")]
    pub file: PathBuf,

    /// Treat warnings as errors.
    #[arg(long)]
    pub strict: bool,
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::Cli;

    #[test]
    fn cli_is_well_formed() {
        Cli::command().debug_assert();
    }
}

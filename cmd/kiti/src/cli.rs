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

    /// Install and remove the operating system of bare-metal nodes.
    #[command(subcommand)]
    Os(OsCommand),

    /// Build and remove the kit's Kubernetes cluster.
    #[command(subcommand)]
    Cluster(ClusterCommand),

    /// Install and remove services on the cluster.
    #[command(subcommand)]
    Service(ServiceCommand),

    /// Run and inspect workflows.
    #[command(subcommand)]
    Workflow(WorkflowCommand),

    /// Inspect the available workflow plugins.
    #[command(subcommand)]
    Plugin(PluginCommand),

    /// Work with kit files.
    #[command(subcommand)]
    Kit(KitCommand),

    /// Check that the Day-0 host and the kit are ready; changes nothing.
    ///
    /// Exits 1 when any check fails.
    Doctor {
        /// Kit to check as well; without it only the host is checked.
        #[arg(short = 'k', long = "kit")]
        kit: Option<PathBuf>,
    },

    /// Show what exists now: Day-0 host, OS, cluster, services, workflows.
    Status(KitArg),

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

#[derive(Debug, Subcommand)]
pub(crate) enum ClusterCommand {
    /// Create the cluster, or bring it to the kit (install and join missing nodes).
    Build(ClusterArgs),

    /// Install and join the named nodes of the kit.
    Join {
        #[command(flatten)]
        args: ClusterArgs,
        /// Node to join (repeatable), as named in `spec.nodes`.
        #[arg(long = "node", value_name = "NAME", required = true)]
        nodes: Vec<String>,
    },

    /// Delete the cluster, or with `--node` drain, delete and clean up single nodes.
    Remove {
        #[command(flatten)]
        args: ClusterArgs,
        /// Node to remove (repeatable); it must still be listed in `spec.nodes`.
        #[arg(long = "node", value_name = "NAME")]
        nodes: Vec<String>,
    },

    /// Print the path of the cluster's admin kubeconfig.
    Kubeconfig(KitArg),
}

#[derive(Debug, Subcommand)]
pub(crate) enum OsCommand {
    /// Network-boot the nodes and write `spec.os.image`; provisioned nodes are left alone.
    Provision(OsArgs),

    /// Undeploy the nodes (no disk wipe) and forget them; stops Ironic when none is left.
    Deprovision(OsArgs),
}

#[derive(Debug, Args)]
pub(crate) struct OsArgs {
    #[command(flatten)]
    pub kit: KitArg,
    /// Node to act on (repeatable), as named in `spec.nodes`; default: all.
    #[arg(long = "node", value_name = "NAME")]
    pub nodes: Vec<String>,
}

#[derive(Debug, Args)]
pub(crate) struct ClusterArgs {
    #[command(flatten)]
    pub kit: KitArg,

    /// Trust and record SSH host keys of nodes not yet in `known_hosts`
    /// (a changed key is still rejected).
    #[arg(long)]
    pub accept_new_host_keys: bool,
}

#[derive(Debug, Subcommand)]
pub(crate) enum ServiceCommand {
    /// Catalog services, what the kit selects, and what is installed.
    List(KitArg),

    /// Fetch charts and mirror every image into the Day-0 registry.
    Build(KitArg),

    /// Install or upgrade the selected services; remove deselected ones.
    Deploy {
        #[command(flatten)]
        kit: KitArg,
        /// Validate against the cluster (server-side dry run); change nothing.
        #[arg(long)]
        dry_run: bool,
    },

    /// Uninstall one service.
    Remove {
        #[command(flatten)]
        kit: KitArg,
        /// Service name.
        name: String,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum WorkflowCommand {
    /// Run a workflow; completed steps with unchanged input are reused.
    Run(WorkflowRun),

    /// Check a workflow without running it.
    Validate {
        /// Workflow file.
        file: PathBuf,
    },
}

#[derive(Debug, Args)]
pub(crate) struct WorkflowRun {
    /// Workflow file.
    pub file: PathBuf,

    /// Kit the workflow runs for; its directory is the workspace.
    /// Without it, the current directory is the workspace.
    #[arg(short = 'k', long = "kit")]
    pub kit: Option<PathBuf>,

    /// Workflow input, `name=value` (repeatable). Available as `vars.name`.
    #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_var)]
    pub vars: Vec<(String, String)>,

    /// Show the plan (order, parallel groups, reusable steps) and stop.
    #[arg(long)]
    pub dry_run: bool,

    /// Ignore results of earlier runs and run every step.
    #[arg(long)]
    pub fresh: bool,
}

#[derive(Debug, Subcommand)]
pub(crate) enum PluginCommand {
    /// List plugins: the built-ins, plus a workflow's external plugins.
    List {
        /// Also load the external plugins declared in this workflow.
        #[arg(long, short = 'w')]
        workflow: Option<PathBuf>,
    },

    /// Show a plugin's input and output schema and where it comes from.
    Show {
        /// Plugin name, e.g. `core.download`.
        name: String,

        /// Also load the external plugins declared in this workflow.
        #[arg(long, short = 'w')]
        workflow: Option<PathBuf>,
    },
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

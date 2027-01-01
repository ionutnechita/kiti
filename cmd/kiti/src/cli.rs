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

    /// Append the log to this file (mode 0600, no colours, with
    /// timestamps, secrets redacted) at the stderr level but at least
    /// info. Default: `.kiti/logs/kiti.log` of the kit's workspace when it
    /// exists; `off` disables it.
    #[arg(long, value_name = "PATH", env = "KITI_LOG_FILE", global = true)]
    pub log_file: Option<PathBuf>,

    /// Write no log file, not even the workspace's (wins over
    /// `--log-file`).
    #[arg(long, global = true)]
    pub no_log_file: bool,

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
        /// Refused while a cluster, a management cluster or provisioned
        /// nodes are recorded.
        #[arg(long)]
        purge: bool,
        /// Purge even then (their kubeconfigs, tokens and keys are lost).
        #[arg(long, requires = "purge")]
        force: bool,
    },

    /// Put images into the Day-0 registry.
    #[command(subcommand)]
    Image(ImageCommand),

    /// Keep files (firmware, models, disk images) in the Day-0 registry.
    #[command(subcommand)]
    Artifact(ArtifactCommand),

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

    /// Work with service catalogs.
    #[command(subcommand)]
    Catalog(CatalogCommand),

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

    /// Inspect and rotate the workspace certificates.
    #[command(subcommand)]
    Pki(PkiCommand),

    /// Print version information.
    Version,

    /// Generate shell completions.
    Completion {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
}

/// Where a command's workspace is, for the default log file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WorkspaceHint<'a> {
    /// The directory of this kit file.
    Kit(&'a std::path::Path),
    /// The current directory (`workflow run` without `--kit`).
    CurrentDir,
}

impl Command {
    /// Whether two of these must not run in one workspace at the same time:
    /// they change the host, nodes, cluster or records of it. Not the ones
    /// that only read, nor those that add to the registry or run what the
    /// user wrote (`exec run`), which are useful side by side.
    pub(crate) fn is_exclusive(&self) -> bool {
        match self {
            Self::Init(_)
            | Self::Deinit { .. }
            | Self::Os(_)
            | Self::Cluster(
                ClusterCommand::Build { .. }
                | ClusterCommand::Join { .. }
                | ClusterCommand::Remove { .. }
                | ClusterCommand::Restore { .. },
            )
            | Self::Service(ServiceCommand::Build(_) | ServiceCommand::Remove { .. })
            | Self::Pki(PkiCommand::Rotate { .. }) => true,
            Self::Service(ServiceCommand::Deploy { dry_run, .. }) => !dry_run,
            Self::Workflow(WorkflowCommand::Run(r)) => !r.dry_run,
            Self::Cluster(
                ClusterCommand::Snapshot { .. }
                | ClusterCommand::Kubeconfig(_)
                | ClusterCommand::JoinCommand(_),
            )
            | Self::Service(ServiceCommand::List(_))
            | Self::Pki(PkiCommand::List(_))
            | Self::Workflow(WorkflowCommand::Validate { .. })
            | Self::Image(_)
            | Self::Artifact(_)
            | Self::Exec(_)
            | Self::Catalog(_)
            | Self::Plugin(_)
            | Self::Kit(_)
            | Self::Doctor { .. }
            | Self::Status(_)
            | Self::Version
            | Self::Completion { .. } => false,
        }
    }

    /// The workspace a command acts in; `None` for commands that only
    /// read files or print.
    pub(crate) fn workspace_hint(&self) -> Option<WorkspaceHint<'_>> {
        use WorkspaceHint::Kit;
        Some(match self {
            Self::Init(k) | Self::Status(k) | Self::Deinit { kit: k, .. } => Kit(&k.file),
            Self::Exec(ExecCommand::Run(r)) => Kit(&r.kit.file),
            Self::Os(OsCommand::Provision { args: a, .. } | OsCommand::Deprovision(a)) => {
                Kit(&a.kit.file)
            }
            Self::Cluster(
                ClusterCommand::Build { args, .. }
                | ClusterCommand::Join { args, .. }
                | ClusterCommand::Remove { args, .. }
                | ClusterCommand::Snapshot { args, .. }
                | ClusterCommand::Restore { args, .. },
            ) => Kit(&args.kit.file),
            Self::Cluster(ClusterCommand::Kubeconfig(a)) => Kit(&a.kit.file),
            Self::Cluster(ClusterCommand::JoinCommand(a)) => Kit(&a.kit.file),
            Self::Image(ImageCommand::Import { kit, .. })
            | Self::Artifact(
                ArtifactCommand::Push { kit, .. } | ArtifactCommand::Pull { kit, .. },
            )
            | Self::Service(
                ServiceCommand::List(kit)
                | ServiceCommand::Build(kit)
                | ServiceCommand::Deploy { kit, .. }
                | ServiceCommand::Remove { kit, .. },
            )
            | Self::Pki(PkiCommand::List(kit) | PkiCommand::Rotate { kit, .. }) => Kit(&kit.file),
            Self::Workflow(WorkflowCommand::Run(r)) => match &r.kit {
                Some(f) => Kit(f),
                None => WorkspaceHint::CurrentDir,
            },
            Self::Doctor { kit: Some(f) } => Kit(f),
            Self::Doctor { kit: None }
            | Self::Workflow(WorkflowCommand::Validate { .. })
            | Self::Catalog(_)
            | Self::Plugin(_)
            | Self::Kit(_)
            | Self::Version
            | Self::Completion { .. } => return None,
        })
    }
}

#[derive(Debug, Subcommand)]
pub(crate) enum PkiCommand {
    /// List the CA and every certificate bundle with its expiry and the CA
    /// that signed it; during a rotation, the previous generation too.
    List(KitArg),

    /// Begin a rotation: every certificate is reissued (with `--ca`: from
    /// a new CA) when what uses it is next deployed. Without `--ca` the
    /// local registry is restarted with its new one right away; with it,
    /// by `kiti init` once `kiti cluster build` made nodes trust the new CA.
    ///
    /// Nothing is deleted: the previous generation is kept, and its CA
    /// stays trusted (nodes get both on `kiti cluster build`), until
    /// `--finish`.
    Rotate {
        #[command(flatten)]
        kit: KitArg,
        /// Replace the CA: with the kit's `spec.host.pki.ca` when set,
        /// else a newly generated one.
        #[arg(long, conflicts_with = "finish")]
        ca: bool,
        /// End the rotation: drop the previous generation and stop trusting
        /// the previous CA. Refused while a certificate still needs it.
        #[arg(long)]
        finish: bool,
        /// With `--finish`: even when certificates still need the previous CA.
        #[arg(long, requires = "finish")]
        force: bool,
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

#[derive(Debug, Subcommand)]
pub(crate) enum ImageCommand {
    /// Import `docker save` tarballs, OCI layouts (directories or
    /// tarballs) and images of the local Docker or Podman into the Day-0
    /// registry, where nodes pull them from.
    ///
    /// Each image lands at `<registry>/<source-host>/<repository>`, like a
    /// mirrored image; blobs and manifests are verified against their
    /// digests.
    Import {
        #[command(flatten)]
        kit: KitArg,
        /// Archives to import.
        #[arg(required_unless_present = "local", value_name = "FILE")]
        files: Vec<PathBuf>,
        /// Image of the local Docker or Podman store to import, e.g.
        /// `sensor:1.4.0` (repeatable).
        #[arg(long = "local", value_name = "IMAGE")]
        local: Vec<String>,
        /// Image name (`nginx:1.27`) for an archive holding one image whose
        /// archive does not name it fully.
        #[arg(long, value_name = "IMAGE")]
        name: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum ArtifactCommand {
    /// Push a file into the Day-0 registry as an OCI artifact.
    ///
    /// It lands at `<registry>/files/<NAME>`; a file the registry already
    /// has is not sent again. Pack a directory with `tar` first.
    Push {
        #[command(flatten)]
        kit: KitArg,
        /// File to push.
        #[arg(value_name = "FILE")]
        path: PathBuf,
        /// Name in the registry, e.g. `fw/bios:1.2` (tag `latest` if none
        /// is given).
        #[arg(value_name = "NAME[:TAG]")]
        name: String,
    },

    /// Download a file pushed with `artifact push`, verified against its
    /// size and digest.
    Pull {
        #[command(flatten)]
        kit: KitArg,
        /// Name in the registry, or the reference `artifact push` printed.
        #[arg(value_name = "NAME[:TAG|@DIGEST]")]
        name: String,
        /// Destination file (mode 0600), or an existing directory to put it
        /// in under the file name recorded when it was pushed.
        #[arg(long, value_name = "PATH", default_value = ".")]
        to: PathBuf,
        /// Replace an existing file.
        #[arg(long)]
        force: bool,
    },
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
    Build {
        #[command(flatten)]
        args: ClusterArgs,
        /// Only download and cache the provider's artifacts and mirror its
        /// images (the KIND node image too); touch no node. A later build
        /// then works with the Day-0 host offline.
        #[arg(long)]
        download_only: bool,
    },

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

    /// Save a snapshot of the cluster's etcd (kubeadm, RKE2).
    ///
    /// It is taken on a healthy control plane, copied to this host and
    /// verified. The file holds every Secret of the cluster: keep it
    /// private.
    Snapshot {
        #[command(flatten)]
        args: ClusterArgs,
        /// New file, or an existing directory to put it in; default:
        /// `.kiti/snapshots`.
        #[arg(long, value_name = "PATH")]
        to: Option<PathBuf>,
    },

    /// Replace the cluster's state with a snapshot (kubeadm with one control
    /// plane).
    ///
    /// Objects created after the snapshot are lost and deleted ones come
    /// back; the API is down meanwhile. The etcd data from before stays on
    /// the control plane.
    Restore {
        #[command(flatten)]
        args: ClusterArgs,
        /// File written by `cluster snapshot`, with its `.json` next to it.
        #[arg(value_name = "FILE")]
        snapshot: PathBuf,
        /// Really replace the state of the cluster.
        #[arg(long)]
        force: bool,
        /// Accept a snapshot of another cluster, or one without its `.json`.
        #[arg(long)]
        other_cluster: bool,
    },

    /// Print the path of the cluster's admin kubeconfig, or export it.
    ///
    /// The exported cluster, user and context are named `kiti-<kit>`.
    Kubeconfig(KubeconfigArgs),

    /// Print what a node kiti does not install needs to join the cluster.
    ///
    /// For machines kiti cannot install itself (another architecture, a
    /// board prepared by hand): a `sh` script (`-o json`: files and
    /// commands) writing the node's configuration and joining it, kubeadm
    /// with a fresh bootstrap token, RKE2 with the cluster's join token.
    /// With `--control-plane` the node joins as a control plane (kubeadm:
    /// the certificates are uploaded again on a control plane over SSH).
    /// It holds secrets: printed to stdout only, never logged.
    JoinCommand(JoinCommandArgs),
}

#[derive(Debug, Args)]
pub(crate) struct JoinCommandArgs {
    #[command(flatten)]
    pub kit: KitArg,

    /// Name the node registers with; its host name when omitted.
    #[arg(long = "node", value_name = "NAME")]
    pub node: Option<String>,

    /// Hours the kubeadm bootstrap token stays valid (with
    /// `--control-plane` at most 2: the uploaded certificates expire then).
    #[arg(long, value_name = "HOURS", default_value_t = 24,
          value_parser = clap::value_parser!(u32).range(1..=720))]
    pub ttl_hours: u32,

    /// Join as a control-plane node (etcd member) instead of a worker.
    #[arg(long)]
    pub control_plane: bool,

    /// Trust and record SSH host keys of nodes not yet in `known_hosts`
    /// (kubeadm `--control-plane` connects to a control plane).
    #[arg(long)]
    pub accept_new_host_keys: bool,
}

#[derive(Debug, Args)]
pub(crate) struct KubeconfigArgs {
    #[command(flatten)]
    pub kit: KitArg,

    /// Write the kubeconfig to PATH (replaced, mode 0600).
    #[arg(long, value_name = "PATH", conflicts_with = "merge")]
    pub export: Option<PathBuf>,

    /// Merge it into the first file of `$KUBECONFIG`, else `~/.kube/config`,
    /// and make it the current context; other contexts are kept.
    #[arg(long)]
    pub merge: bool,
}

#[derive(Debug, Subcommand)]
pub(crate) enum OsCommand {
    /// Network-boot the nodes and write `spec.os.image`; provisioned nodes are left alone.
    Provision {
        #[command(flatten)]
        args: OsArgs,
        /// Only download and cache the OS images, the deploy ramdisk and
        /// the package mirror, and mirror the service images; touch no
        /// node. A later provision then works with the Day-0 host offline.
        #[arg(long)]
        download_only: bool,
    },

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
pub(crate) enum CatalogCommand {
    /// Pin a chart of a Helm repository: download it, check it and print a
    /// catalog entry with its URL and sha256 digest.
    ///
    /// Trust is placed when you run this: review the chart before you
    /// commit the entry.
    Pin {
        /// Helm repository URL (the directory holding `index.yaml`).
        repo: String,
        /// Chart name.
        chart: String,
        /// Chart version.
        #[arg(value_name = "VERSION")]
        chart_version: String,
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

    #[test]
    fn workspace_hints() {
        use std::path::Path;

        use clap::Parser as _;

        use super::WorkspaceHint;
        let hint = |args: &[&str]| {
            let cli = Cli::try_parse_from(args).unwrap();
            format!("{:?}", cli.command.workspace_hint())
        };
        assert_eq!(
            hint(&["kiti", "cluster", "build", "-k", "w/kit.yaml"]),
            format!("{:?}", Some(WorkspaceHint::Kit(Path::new("w/kit.yaml"))))
        );
        assert_eq!(
            hint(&["kiti", "workflow", "run", "wf.yaml"]),
            format!("{:?}", Some(WorkspaceHint::CurrentDir))
        );
        assert_eq!(hint(&["kiti", "kit", "validate"]), "None");
        let cli = Cli::try_parse_from(["kiti", "--no-log-file", "status"]).unwrap();
        assert!(cli.no_log_file);
    }
}

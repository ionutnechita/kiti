// SPDX-License-Identifier: Apache-2.0
//! `kiti` command-line interface. Thin by design: argument parsing, output
//! formatting and exit codes live here; behaviour lives in `pkg/*`.

mod cli;
mod cluster;
mod day0;
mod doctor;
mod exec;
mod kit;
mod os;
mod plugin;
mod service;
mod status;
mod workflow;

use std::process::ExitCode;

use clap::Parser;

use cli::{Cli, Command, Output};

/// Exit codes. Usage errors exit 2 (clap's convention).
const EXIT_FAILURE: u8 = 1;

fn main() -> ExitCode {
    let cli = Cli::parse();
    kiti_core::tls::ensure_crypto_provider();
    init_tracing(cli.verbose, cli.quiet);
    match run(&cli) {
        Ok(code) => code,
        Err(report) => {
            eprintln!("{report:?}");
            ExitCode::from(EXIT_FAILURE)
        }
    }
}

fn run(cli: &Cli) -> miette::Result<ExitCode> {
    match &cli.command {
        Command::Version => {
            version(cli.output);
            Ok(ExitCode::SUCCESS)
        }
        Command::Kit(cmd) => kit::run(cmd, cli.output),
        Command::Init(kit) => block_on(day0::init(kit, cli.output)),
        Command::Deinit { kit, purge } => block_on(day0::deinit(kit, *purge, cli.output)),
        Command::Exec(cli::ExecCommand::Run(args)) => block_on(exec::run(args, cli.output)),
        Command::Os(cmd) => block_on(os::run(cmd, cli.output)),
        Command::Cluster(cmd) => block_on(cluster::run(cmd, cli.output)),
        Command::Service(cmd) => block_on(service::run(cmd, cli.output)),
        Command::Workflow(cmd) => workflow::run(cmd, cli.output),
        Command::Plugin(cmd) => plugin::run(cmd, cli.output),
        Command::Doctor { kit } => block_on(doctor::run(kit.as_deref(), cli.output)),
        Command::Status(kit) => block_on(status::run(kit, cli.output)),
        Command::Completion { shell } => {
            let mut cmd = <Cli as clap::CommandFactory>::command();
            clap_complete::generate(*shell, &mut cmd, "kiti", &mut std::io::stdout());
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn block_on<F: Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime starts")
        .block_on(f)
}

fn version(output: Output) {
    match output {
        Output::Text => println!("kiti {}", kiti_core::VERSION),
        Output::Json => println!(
            "{}",
            serde_json::json!({
                "version": kiti_core::VERSION,
                "apiVersions": [kiti_api::v1alpha1::API_VERSION],
            })
        ),
    }
}

/// Logs go to stderr so stdout stays machine-readable.
/// `KITI_LOG` (an `EnvFilter` directive) overrides `-v`/`-q`.
fn init_tracing(verbose: u8, quiet: bool) {
    use tracing_subscriber::EnvFilter;
    let level = match (quiet, verbose) {
        (true, _) => "error",
        (false, 0) => "warn",
        (false, 1) => "info",
        (false, 2) => "debug",
        (false, _) => "trace",
    };
    let filter = EnvFilter::try_from_env("KITI_LOG").unwrap_or_else(|_| EnvFilter::new(level));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .without_time()
        .init();
}

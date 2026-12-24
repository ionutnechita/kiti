// SPDX-License-Identifier: Apache-2.0
//! `kiti` command-line interface. Thin by design: argument parsing, output
//! formatting and exit codes live here; behaviour lives in `pkg/*`.

mod catalog;
mod cli;
mod cluster;
mod day0;
mod doctor;
mod exec;
mod kit;
mod os;
mod pki;
mod plugin;
mod service;
mod status;
mod workflow;

use std::path::Path;
use std::process::ExitCode;

use clap::Parser;
use miette::{IntoDiagnostic as _, WrapErr as _};

use cli::{Cli, Command, Output};

/// Exit codes. Usage errors exit 2 (clap's convention).
const EXIT_FAILURE: u8 = 1;

fn main() -> ExitCode {
    let cli = Cli::parse();
    kiti_core::tls::ensure_crypto_provider();
    if let Err(report) = init_tracing(cli.verbose, cli.quiet, cli.log_file.as_deref()) {
        eprintln!("{report:?}");
        return ExitCode::from(EXIT_FAILURE);
    }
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
        Command::Deinit { kit, purge, force } => {
            block_on(day0::deinit(kit, *purge, *force, cli.output))
        }
        Command::Image(cmd) => block_on(day0::image(cmd, cli.output)),
        Command::Exec(cli::ExecCommand::Run(args)) => block_on(exec::run(args, cli.output)),
        Command::Os(cmd) => block_on(os::run(cmd, cli.output)),
        Command::Cluster(cmd) => block_on(cluster::run(cmd, cli.output)),
        Command::Service(cmd) => block_on(service::run(cmd, cli.output)),
        Command::Catalog(cmd) => block_on(catalog::run(cmd, cli.output)),
        Command::Workflow(cmd) => workflow::run(cmd, cli.output),
        Command::Plugin(cmd) => plugin::run(cmd, cli.output),
        Command::Doctor { kit } => block_on(doctor::run(kit.as_deref(), cli.output)),
        Command::Status(kit) => block_on(status::run(kit, cli.output)),
        Command::Pki(cmd) => block_on(pki::run(cmd, cli.output)),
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

/// Logs go to stderr so stdout stays machine-readable, and with
/// `--log-file` / `KITI_LOG_FILE` also to that file (appended, 0600).
/// `KITI_LOG` (an `EnvFilter` directive) overrides `-v`/`-q`.
fn init_tracing(verbose: u8, quiet: bool, log_file: Option<&Path>) -> miette::Result<()> {
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::util::SubscriberInitExt as _;
    use tracing_subscriber::{EnvFilter, Layer as _, fmt};
    let level = match (quiet, verbose) {
        (true, _) => "error",
        (false, 0) => "warn",
        (false, 1) => "info",
        (false, 2) => "debug",
        (false, _) => "trace",
    };
    let filter = EnvFilter::try_from_env("KITI_LOG").unwrap_or_else(|_| EnvFilter::new(level));
    let stderr = fmt::layer().with_writer(std::io::stderr).without_time();
    let file = log_file
        .map(|p| open_log(p).map(|f| file_layer(std::sync::Mutex::new(f)).boxed()))
        .transpose()?;
    tracing_subscriber::registry()
        .with(filter)
        .with(stderr)
        .with(file)
        .init();
    Ok(())
}

/// The log file's layer: no colours, with timestamps.
fn file_layer<S, W>(writer: W) -> impl tracing_subscriber::Layer<S>
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
    W: for<'w> tracing_subscriber::fmt::MakeWriter<'w> + Send + Sync + 'static,
{
    tracing_subscriber::fmt::layer()
        .with_writer(writer)
        .with_ansi(false)
        .fmt_fields(PlainFields::default())
}

/// Field formatting of the log file. A type of its own: span fields are
/// formatted once per formatter type and cached, so sharing the stderr
/// layer's type would copy its colours into the file.
#[derive(Default)]
struct PlainFields(tracing_subscriber::fmt::format::DefaultFields);

impl<'w> tracing_subscriber::fmt::FormatFields<'w> for PlainFields {
    fn format_fields<R: tracing_subscriber::field::RecordFields>(
        &self,
        writer: tracing_subscriber::fmt::format::Writer<'w>,
        fields: R,
    ) -> std::fmt::Result {
        self.0.format_fields(writer, fields)
    }
}

/// Open `path` for appending, creating it (and its directory) with mode
/// 0600; an existing file is tightened to 0600 too.
fn open_log(path: &Path) -> miette::Result<std::fs::File> {
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let ctx = || format!("cannot open log file `{}`", path.display());
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .into_diagnostic()
            .wrap_err_with(ctx)?;
    }
    let f = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)
        .into_diagnostic()
        .wrap_err_with(ctx)?;
    f.set_permissions(std::fs::Permissions::from_mode(0o600))
        .into_diagnostic()
        .wrap_err_with(ctx)?;
    Ok(f)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tracing_subscriber::layer::SubscriberExt as _;

    #[derive(Clone, Default)]
    struct Buf(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn file_log_has_no_colours_even_in_span_fields() {
        let (term, file) = (Buf::default(), Buf::default());
        let (t, f) = (term.clone(), file.clone());
        let sub = tracing_subscriber::registry()
            .with(
                tracing_subscriber::fmt::layer()
                    .with_ansi(true)
                    .with_writer(move || t.clone()),
            )
            .with(super::file_layer(move || f.clone()));
        tracing::subscriber::with_default(sub, || {
            let span = tracing::info_span!("req", url = "https://x/version");
            let _g = span.enter();
            tracing::info!(step = "s", "hello");
        });
        let term = String::from_utf8(term.0.lock().unwrap().clone()).unwrap();
        let file = String::from_utf8(file.0.lock().unwrap().clone()).unwrap();
        assert!(term.contains('\u{1b}'), "{term}");
        assert!(
            file.contains("url=\"https://x/version\"") || file.contains("url=https://x/version"),
            "{file}"
        );
        assert!(!file.contains('\u{1b}'), "{file}");
    }
}

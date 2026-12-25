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

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use miette::{IntoDiagnostic as _, WrapErr as _};

use cli::{Cli, Command, Output};

/// Exit codes. Usage errors exit 2 (clap's convention).
const EXIT_FAILURE: u8 = 1;

/// Target of the final error event: the log file records it, stderr
/// already shows the report.
const ERROR_TARGET: &str = "kiti::failed";

/// File name of the workspace log in `.kiti/logs/`.
const DEFAULT_LOG_NAME: &str = "kiti.log";

/// A log file larger than this is moved to `<name>.1` (replacing an older
/// one) when kiti starts.
const LOG_ROTATE_BYTES: u64 = 10 << 20;

fn main() -> ExitCode {
    let cli = Cli::parse();
    kiti_core::tls::ensure_crypto_provider();
    if let Err(report) = init_tracing(cli.verbose, cli.quiet, log_file(&cli).as_deref()) {
        print_error(&report);
        return ExitCode::from(EXIT_FAILURE);
    }
    match run(&cli) {
        Ok(code) => code,
        Err(report) => {
            tracing::error!(target: ERROR_TARGET, "{}", kiti_core::redact::redact(&format!("{report:?}")));
            print_error(&report);
            ExitCode::from(EXIT_FAILURE)
        }
    }
}

/// `v` as pretty JSON with every string redacted ([`kiti_core::redact`]),
/// for reports that quote the output of other programs.
pub(crate) fn redacted_json<T: serde::Serialize>(v: &T) -> miette::Result<String> {
    let mut v = serde_json::to_value(v).into_diagnostic()?;
    kiti_core::redact::redact_json(&mut v);
    serde_json::to_string_pretty(&v).into_diagnostic()
}

/// Errors can quote the output of other programs: redact before printing.
fn print_error(report: &miette::Report) {
    eprintln!("{}", kiti_core::redact::redact(&format!("{report:?}")));
}

/// Where the log file goes: `--log-file`/`KITI_LOG_FILE` when given,
/// nowhere with `--no-log-file` or `KITI_LOG_FILE=off`, else
/// `.kiti/logs/kiti.log` of the command's workspace when that workspace
/// exists (so commands outside a workspace create nothing).
fn log_file(cli: &Cli) -> Option<PathBuf> {
    if cli.no_log_file {
        return None;
    }
    match cli.log_file.as_deref() {
        Some(p) if p == Path::new("off") => return None,
        Some(p) if !p.as_os_str().is_empty() => return Some(p.to_owned()),
        _ => {}
    }
    let dir = match cli.command.workspace_hint()? {
        cli::WorkspaceHint::Kit(file) => file
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .to_owned(),
        cli::WorkspaceHint::CurrentDir => PathBuf::from("."),
    };
    let ws = kiti_core::Workspace::new(dir);
    ws.state_dir()
        .is_dir()
        .then(|| ws.logs_dir().join(DEFAULT_LOG_NAME))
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

/// Logs go to stderr so stdout stays machine-readable, and to the log
/// file (see [`log_file`]; appended, 0600, rotated at
/// [`LOG_ROTATE_BYTES`]) at the stderr level but at least `info`.
/// `KITI_LOG` (an `EnvFilter` directive) overrides `-v`/`-q` for both.
/// Every line is redacted ([`kiti_core::redact`]) before it is written.
fn init_tracing(verbose: u8, quiet: bool, log_file: Option<&Path>) -> miette::Result<()> {
    use tracing_subscriber::filter::{FilterExt as _, filter_fn};
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::util::SubscriberInitExt as _;
    use tracing_subscriber::{EnvFilter, Layer as _, fmt};
    let level = |v: u8| match (quiet, v) {
        (true, 0) => "error",
        (false, 0) => "warn",
        (_, 1) => "info",
        (_, 2) => "debug",
        (_, _) => "trace",
    };
    let filter =
        |lvl: &str| EnvFilter::try_from_env("KITI_LOG").unwrap_or_else(|_| EnvFilter::new(lvl));
    let stderr = fmt::layer()
        .with_writer(Redacting(std::io::stderr))
        .without_time()
        .with_filter(filter(level(verbose)).and(filter_fn(|m| m.target() != ERROR_TARGET)));
    let file = log_file
        .map(|p| {
            open_log(p).map(|f| {
                file_layer(Redacting(std::sync::Mutex::new(f)))
                    .with_filter(filter(level(verbose.max(1))))
                    .boxed()
            })
        })
        .transpose()?;
    tracing_subscriber::registry()
        .with(stderr)
        .with(file)
        .init();
    Ok(())
}

/// A log writer that redacts each formatted event before writing it (the
/// formatter hands over one whole event per write).
struct Redacting<M>(M);

impl<'a, M: tracing_subscriber::fmt::MakeWriter<'a>> tracing_subscriber::fmt::MakeWriter<'a>
    for Redacting<M>
{
    type Writer = Redacting<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        Redacting(self.0.make_writer())
    }
}

impl<W: std::io::Write> std::io::Write for Redacting<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        self.0
            .write_all(kiti_core::redact::redact(&text).as_bytes())?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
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
/// 0600; an existing file is tightened to 0600 too. A file larger than
/// [`LOG_ROTATE_BYTES`] is first moved to `<path>.1`.
fn open_log(path: &Path) -> miette::Result<std::fs::File> {
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let ctx = || format!("cannot open log file `{}`", path.display());
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .into_diagnostic()
            .wrap_err_with(ctx)?;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > LOG_ROTATE_BYTES) {
        let mut old = path.as_os_str().to_owned();
        old.push(".1");
        std::fs::rename(path, old)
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
    fn log_file_defaults_to_an_existing_workspace() {
        use clap::Parser as _;
        let d = tempfile::tempdir().unwrap();
        let kit = d.path().join("kit.yaml");
        let kit = kit.to_str().unwrap();
        let path = |args: &[&str]| super::log_file(&super::Cli::try_parse_from(args).unwrap());
        assert_eq!(
            path(&["kiti", "status", "-k", kit]),
            None,
            "no workspace yet"
        );
        std::fs::create_dir(d.path().join(".kiti")).unwrap();
        assert_eq!(
            path(&["kiti", "status", "-k", kit]),
            Some(d.path().join(".kiti/logs/kiti.log"))
        );
        assert_eq!(path(&["kiti", "--no-log-file", "status", "-k", kit]), None);
        assert_eq!(
            path(&["kiti", "--log-file", "off", "status", "-k", kit]),
            None
        );
        assert_eq!(
            path(&["kiti", "--log-file", "/x/y.log", "kit", "validate"]),
            Some("/x/y.log".into())
        );
        assert_eq!(path(&["kiti", "kit", "validate", kit]), None);
    }

    #[test]
    fn big_log_is_rotated_and_files_are_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("logs/kiti.log");
        drop(super::open_log(&p).unwrap());
        std::fs::File::options()
            .write(true)
            .open(&p)
            .unwrap()
            .set_len(super::LOG_ROTATE_BYTES + 1)
            .unwrap();
        drop(super::open_log(&p).unwrap());
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 0);
        assert_eq!(
            std::fs::metadata(d.path().join("logs/kiti.log.1"))
                .unwrap()
                .len(),
            super::LOG_ROTATE_BYTES + 1
        );
        let mode = std::fs::metadata(&p).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn log_lines_are_redacted() {
        let file = Buf::default();
        let f = file.clone();
        let sub = tracing_subscriber::registry()
            .with(super::file_layer(super::Redacting(move || f.clone())));
        kiti_core::redact::register(&secrecy::SecretString::from(
            "kiti-main-test-secret-42".to_owned(),
        ));
        tracing::subscriber::with_default(sub, || {
            tracing::warn!(
                stderr = "x kiti-main-test-secret-42 y",
                "command failed: password=abc123"
            );
        });
        let file = String::from_utf8(file.0.lock().unwrap().clone()).unwrap();
        assert!(!file.contains("kiti-main-test-secret-42"), "{file}");
        assert!(!file.contains("abc123"), "{file}");
        assert!(file.contains("password=***"), "{file}");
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

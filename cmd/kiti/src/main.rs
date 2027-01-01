// SPDX-License-Identifier: Apache-2.0
//! `kiti` command-line interface. Thin by design: argument parsing, output
//! formatting and exit codes live here; behaviour lives in `pkg/*`.

mod artifact;
mod catalog;
mod cli;
mod cluster;
mod day0;
mod doctor;
mod exec;
mod interrupt;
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
/// one), when kiti starts and when a write takes it past this size.
const LOG_ROTATE_BYTES: u64 = 10 << 20;

/// At most this much log is kept in memory while `init` has not created
/// the workspace yet; later lines are dropped until it exists.
const LOG_PENDING_BYTES: usize = 1 << 20;

fn main() -> ExitCode {
    let cli = Cli::parse();
    kiti_core::tls::ensure_crypto_provider();
    let log = match init_tracing(cli.verbose, cli.quiet, log_file(&cli)) {
        Ok(log) => log,
        Err(report) => {
            print_error(&report);
            return ExitCode::from(EXIT_FAILURE);
        }
    };
    let code = match run(&cli) {
        Ok(code) => code,
        Err(report) => {
            tracing::error!(target: ERROR_TARGET, "{}", kiti_core::redact::redact(&format!("{report:?}")));
            print_error(&report);
            ExitCode::from(EXIT_FAILURE)
        }
    };
    // Lines kept while `init` had not created the workspace yet.
    if let Some(mut log) = log {
        let _ = std::io::Write::flush(&mut log);
    }
    code
}

/// `v` as pretty JSON with every string redacted ([`kiti_core::redact`]),
/// for reports that quote the output of other programs. Fields keep their
/// order.
pub(crate) fn redacted_json<T: serde::Serialize>(v: &T) -> miette::Result<String> {
    kiti_core::redact::to_json_pretty(v).into_diagnostic()
}

/// Errors can quote the output of other programs: redact before printing.
fn print_error(report: &miette::Report) {
    eprintln!("{}", kiti_core::redact::redact(&format!("{report:?}")));
}

/// Where the log file goes.
#[derive(Debug, PartialEq)]
struct LogTarget {
    path: PathBuf,
    /// Open the file only once this directory exists (the workspace that
    /// `init` is about to create).
    wait_for: Option<PathBuf>,
}

/// The workspace of the command, if it acts in one.
fn workspace(cmd: &Command) -> Option<kiti_core::Workspace> {
    let dir = match cmd.workspace_hint()? {
        cli::WorkspaceHint::Kit(file) => file
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .to_owned(),
        cli::WorkspaceHint::CurrentDir => PathBuf::from("."),
    };
    Some(kiti_core::Workspace::new(dir))
}

/// Where the log file goes: `--log-file`/`KITI_LOG_FILE` when given,
/// nowhere with `--no-log-file` or `KITI_LOG_FILE=off`, else
/// `.kiti/logs/kiti.log` of the command's workspace when that workspace
/// exists or `init` creates it (so commands outside a workspace create
/// nothing).
fn log_file(cli: &Cli) -> Option<LogTarget> {
    if cli.no_log_file {
        return None;
    }
    match cli.log_file.as_deref() {
        Some(p) if p == Path::new("off") => return None,
        Some(p) if !p.as_os_str().is_empty() => {
            return Some(LogTarget {
                path: p.to_owned(),
                wait_for: None,
            });
        }
        _ => {}
    }
    let ws = workspace(&cli.command)?;
    let path = ws.logs_dir().join(DEFAULT_LOG_NAME);
    if ws.state_dir().is_dir() {
        return Some(LogTarget {
            path,
            wait_for: None,
        });
    }
    matches!(cli.command, Command::Init(_)).then(|| LogTarget {
        path,
        wait_for: Some(ws.state_dir()),
    })
}

fn run(cli: &Cli) -> miette::Result<ExitCode> {
    let _lock = workspace(&cli.command)
        .filter(|_| cli.command.is_exclusive())
        .map(|ws| kiti_core::WorkspaceLock::acquire(&ws))
        .transpose()?;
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
        Command::Image(cmd) => block_on(interrupt::drop_on_signal(day0::image(cmd, cli.output))),
        Command::Artifact(cmd) => {
            block_on(interrupt::drop_on_signal(artifact::run(cmd, cli.output)))
        }
        Command::Exec(cli::ExecCommand::Run(args)) => block_on(exec::run(args, cli.output)),
        Command::Os(cmd) => block_on(os::run(cmd, cli.output)),
        Command::Cluster(cmd @ cli::ClusterCommand::Snapshot { .. }) => {
            block_on(interrupt::drop_on_signal(cluster::run(cmd, cli.output)))
        }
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
/// file (see [`log_file`] and [`LogFile`]) at the stderr level but at
/// least `info`. `KITI_LOG` (an `EnvFilter` directive) overrides `-v`/`-q`
/// for both. Every line is redacted ([`kiti_core::redact`]) before it is
/// written. Returns the log file, to flush at the end.
fn init_tracing(
    verbose: u8,
    quiet: bool,
    log_file: Option<LogTarget>,
) -> miette::Result<Option<LogFile>> {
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
    let log = log_file.map(LogFile::new).transpose()?;
    let file = log.clone().map(|f| {
        file_layer(Redacting(f))
            .with_filter(filter(level(verbose.max(1))))
            .boxed()
    });
    tracing_subscriber::registry()
        .with(stderr)
        .with(file)
        .init();
    Ok(log)
}

/// The log file: appended, 0600, moved to `<path>.1` when a write takes it
/// past [`LOG_ROTATE_BYTES`] (between events, so no line is split). For a
/// [`LogTarget::wait_for`] target, events are kept in memory (up to
/// [`LOG_PENDING_BYTES`]) until that directory exists.
#[derive(Clone)]
struct LogFile(std::sync::Arc<std::sync::Mutex<LogState>>);

struct LogState {
    target: LogTarget,
    /// The open file and its length.
    file: Option<(std::fs::File, u64)>,
    pending: Vec<u8>,
}

impl LogFile {
    /// Opens the file now unless it waits for its directory, so a bad
    /// `--log-file` fails the command before it starts.
    fn new(target: LogTarget) -> miette::Result<Self> {
        let mut st = LogState {
            target,
            file: None,
            pending: Vec::new(),
        };
        if st.target.wait_for.is_none() {
            let shown = st.target.path.display().to_string();
            st.open()
                .into_diagnostic()
                .wrap_err_with(|| format!("cannot open log file `{shown}`"))?;
        }
        Ok(Self(std::sync::Arc::new(std::sync::Mutex::new(st))))
    }
}

impl LogState {
    /// The open file, opening it (and writing what was kept) once its
    /// directory exists; `None` while it does not.
    fn open(&mut self) -> std::io::Result<Option<&mut (std::fs::File, u64)>> {
        use std::io::Write as _;
        if self.file.is_none() {
            if self.target.wait_for.as_ref().is_some_and(|d| !d.is_dir()) {
                return Ok(None);
            }
            let mut f = open_log(&self.target.path)?;
            let len = f.metadata()?.len();
            f.write_all(&self.pending)?;
            let len = len + self.pending.len() as u64;
            self.pending = Vec::new();
            self.file = Some((f, len));
        }
        Ok(self.file.as_mut())
    }

    fn write(&mut self, buf: &[u8]) -> std::io::Result<()> {
        use std::io::Write as _;
        let Some((f, len)) = self.open()? else {
            if self.pending.len() + buf.len() <= LOG_PENDING_BYTES {
                self.pending.extend_from_slice(buf);
            }
            return Ok(());
        };
        f.write_all(buf)?;
        *len += buf.len() as u64;
        if *len > LOG_ROTATE_BYTES {
            // A failed rename keeps the current file (and retries after
            // another LOG_ROTATE_BYTES); only regular files are moved.
            *len = 0;
            let path = &self.target.path;
            if std::fs::metadata(path).is_ok_and(|m| m.is_file())
                && std::fs::rename(path, rotated(path)).is_ok()
            {
                self.file = None;
                self.open()?;
            }
        }
        Ok(())
    }
}

impl std::io::Write for LogFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .write(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let mut st = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match st.open()? {
            Some((f, _)) => f.flush(),
            None => Ok(()),
        }
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogFile {
    type Writer = Self;

    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

/// `<path>.1`.
fn rotated(path: &Path) -> PathBuf {
    let mut old = path.as_os_str().to_owned();
    old.push(".1");
    old.into()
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
fn open_log(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > LOG_ROTATE_BYTES) {
        std::fs::rename(path, rotated(path))?;
    }
    let f = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)?;
    f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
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
        use std::path::PathBuf;

        use clap::Parser as _;
        let d = tempfile::tempdir().unwrap();
        let kit = d.path().join("kit.yaml");
        let kit = kit.to_str().unwrap();
        let path = |args: &[&str]| super::log_file(&super::Cli::try_parse_from(args).unwrap());
        let at = |p: PathBuf| super::LogTarget {
            path: p,
            wait_for: None,
        };
        assert_eq!(
            path(&["kiti", "status", "-k", kit]),
            None,
            "no workspace yet"
        );
        assert_eq!(
            path(&["kiti", "init", "-k", kit]),
            Some(super::LogTarget {
                path: d.path().join(".kiti/logs/kiti.log"),
                wait_for: Some(d.path().join(".kiti")),
            }),
            "init logs once it created the workspace"
        );
        std::fs::create_dir(d.path().join(".kiti")).unwrap();
        assert_eq!(
            path(&["kiti", "status", "-k", kit]),
            Some(at(d.path().join(".kiti/logs/kiti.log")))
        );
        assert_eq!(
            path(&["kiti", "init", "-k", kit]),
            Some(at(d.path().join(".kiti/logs/kiti.log")))
        );
        assert_eq!(path(&["kiti", "--no-log-file", "status", "-k", kit]), None);
        assert_eq!(
            path(&["kiti", "--log-file", "off", "status", "-k", kit]),
            None
        );
        assert_eq!(
            path(&["kiti", "--log-file", "/x/y.log", "kit", "validate"]),
            Some(at("/x/y.log".into()))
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
    fn log_waits_for_the_workspace_init_creates() {
        use std::io::Write as _;
        use std::os::unix::fs::PermissionsExt as _;
        let d = tempfile::tempdir().unwrap();
        let ws = d.path().join(".kiti");
        let p = ws.join("logs/kiti.log");
        let mut log = super::LogFile::new(super::LogTarget {
            path: p.clone(),
            wait_for: Some(ws.clone()),
        })
        .unwrap();
        log.write_all(b"before\n").unwrap();
        log.flush().unwrap();
        assert!(!ws.exists(), "nothing created before init does");
        std::fs::create_dir(&ws).unwrap();
        log.flush().unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "before\n");
        log.write_all(b"after\n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "before\nafter\n");
        let mode = std::fs::metadata(&p).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn log_is_rotated_while_running() {
        use std::io::Write as _;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("kiti.log");
        let old = d.path().join("kiti.log.1");
        // Just under the cap, then one event that crosses it.
        std::fs::File::create(&p)
            .unwrap()
            .set_len(super::LOG_ROTATE_BYTES - 2)
            .unwrap();
        let mut log = super::LogFile::new(super::LogTarget {
            path: p.clone(),
            wait_for: None,
        })
        .unwrap();
        log.write_all(b"one line\n").unwrap();
        assert_eq!(
            std::fs::metadata(&old).unwrap().len(),
            super::LOG_ROTATE_BYTES - 2 + 9,
            "the line that crossed the cap stays whole in the old file"
        );
        assert!(
            std::fs::read(&old).unwrap().ends_with(b"one line\n"),
            "no line split"
        );
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 0);
        log.write_all(b"next\n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "next\n");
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

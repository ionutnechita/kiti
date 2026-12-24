// SPDX-License-Identifier: Apache-2.0
//! Write external kiti workflow plugins in Rust.
//!
//! An external plugin is an executable that speaks the kiti plugin
//! protocol (newline-delimited JSON-RPC 2.0 on stdin/stdout, see
//! `doc/plugins.md`). This crate implements the protocol: declare typed
//! input and output, implement [`Plugin::run`], and hand the plugin to a
//! [`Server`]:
//!
//! ```no_run
//! use kiti_plugin_sdk::{Context, Error, Plugin, Server};
//! use schemars::JsonSchema;
//! use serde::{Deserialize, Serialize};
//!
//! #[derive(Deserialize, JsonSchema)]
//! #[serde(deny_unknown_fields)]
//! struct Input {
//!     name: String,
//! }
//!
//! #[derive(Serialize, JsonSchema)]
//! struct Output {
//!     greeting: String,
//! }
//!
//! struct Hello;
//!
//! impl Plugin for Hello {
//!     type Input = Input;
//!     type Output = Output;
//!     const NAME: &'static str = "acme.hello";
//!     const DESCRIPTION: &'static str = "Greet someone.";
//!
//!     fn run(&self, ctx: &Context, input: Input) -> Result<Output, Error> {
//!         ctx.info(format!("greeting {}", input.name));
//!         Ok(Output { greeting: format!("hello {}", input.name) })
//!     }
//! }
//!
//! fn main() -> std::process::ExitCode {
//!     Server::new().plugin(Hello).serve()
//! }
//! ```
//!
//! Requests are handled one at a time on the main thread; a background
//! thread keeps reading stdin so a `cancel` notification is seen while a
//! plugin runs ([`Context::is_cancelled`]). Write diagnostics with the
//! [`Context`] log methods or to stderr; never print to stdout, which
//! carries the protocol.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, BufRead, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Version of the protocol this crate speaks.
pub const PROTOCOL_VERSION: u32 = 1;

/// JSON-RPC error codes used by the protocol.
pub mod codes {
    /// A line is not valid JSON.
    pub const PARSE_ERROR: i64 = -32700;
    /// Valid JSON, but not a JSON-RPC request.
    pub const INVALID_REQUEST: i64 = -32600;
    /// Unknown method.
    pub const METHOD_NOT_FOUND: i64 = -32601;
    /// The plugin's input is invalid (kind `invalidInput`).
    pub const INVALID_INPUT: i64 = -32602;
    /// A failure that retrying will not fix (kind `fatal`).
    pub const FATAL: i64 = -32000;
    /// A transient failure (kind `retryable`).
    pub const RETRYABLE: i64 = -32001;
}

/// How kiti should react to a failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorKind {
    /// The input is wrong; never retried.
    InvalidInput,
    /// Transient (network, busy resource); retried when the step allows it.
    Retryable,
    /// Retrying will not help.
    Fatal,
}

impl ErrorKind {
    fn code(self) -> i64 {
        match self {
            Self::InvalidInput => codes::INVALID_INPUT,
            Self::Retryable => codes::RETRYABLE,
            Self::Fatal => codes::FATAL,
        }
    }
}

/// A plugin failure. The message is shown to the user: no secrets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl fmt::Display) -> Self {
        Self {
            kind,
            message: message.to_string(),
        }
    }

    pub fn invalid_input(message: impl fmt::Display) -> Self {
        Self::new(ErrorKind::InvalidInput, message)
    }

    pub fn retryable(message: impl fmt::Display) -> Self {
        Self::new(ErrorKind::Retryable, message)
    }

    pub fn fatal(message: impl fmt::Display) -> Self {
        Self::new(ErrorKind::Fatal, message)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

/// Log level of a [`Context::log`] message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
}

/// One plugin served by the executable.
pub trait Plugin: Send + Sync + 'static {
    type Input: DeserializeOwned + JsonSchema;
    type Output: Serialize + JsonSchema;

    /// `<namespace>.<name>`, lowercase. The namespaces of kiti's built-in
    /// plugins (`core`, `day0`, `executor`, `cluster`, `service`, `os`,
    /// `kiti`) are reserved.
    const NAME: &'static str;
    const DESCRIPTION: &'static str;
    /// Whether kiti may reuse a successful result on a later run when the
    /// input is unchanged. Set to `false` for checks and probes.
    const REUSABLE: bool = true;

    /// Checks beyond the input type (called before every run). The
    /// default accepts every input that deserializes.
    fn validate(&self, input: &Self::Input) -> Result<(), Error> {
        let _ = input;
        Ok(())
    }

    fn run(&self, ctx: &Context, input: Self::Input) -> Result<Self::Output, Error>;
}

/// What kiti tells a plugin about the step it runs in.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireContext {
    #[serde(default)]
    workflow: String,
    #[serde(default)]
    step: String,
    #[serde(default)]
    work_dir: PathBuf,
    #[serde(default)]
    workspace: PathBuf,
    #[serde(default)]
    cache_dir: PathBuf,
    #[serde(default)]
    base_dir: PathBuf,
    #[serde(default)]
    kit: Option<Value>,
}

type Sink = Arc<Mutex<Box<dyn Write + Send>>>;

fn send(out: &Sink, msg: &Value) {
    let mut line = serde_json::to_vec(msg).expect("JSON values serialize");
    line.push(b'\n');
    let mut w = out
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // A closed stdout means kiti is gone; nothing useful is left to do.
    let _ = w.write_all(&line).and_then(|()| w.flush());
}

/// Everything a running plugin may use besides its input.
pub struct Context {
    wire: WireContext,
    out: Sink,
    cancelled: Arc<AtomicBool>,
}

impl fmt::Debug for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Context")
            .field("workflow", &self.wire.workflow)
            .field("step", &self.wire.step)
            .field("work_dir", &self.wire.work_dir)
            .finish_non_exhaustive()
    }
}

impl Context {
    /// Name of the workflow.
    pub fn workflow(&self) -> &str {
        &self.wire.workflow
    }

    /// Id of the step being run.
    pub fn step(&self) -> &str {
        &self.wire.step
    }

    /// A directory for this step only; it is also the process's working
    /// directory and survives between runs.
    pub fn work_dir(&self) -> &Path {
        &self.wire.work_dir
    }

    /// Root of the kiti workspace; places a plugin creates for the user
    /// belong below it.
    pub fn workspace(&self) -> &Path {
        &self.wire.workspace
    }

    /// Shared download cache of the workspace (content-addressed files).
    pub fn cache_dir(&self) -> &Path {
        &self.wire.cache_dir
    }

    /// Directory of the workflow file; relative paths of existing files
    /// in inputs resolve here.
    pub fn base_dir(&self) -> &Path {
        &self.wire.base_dir
    }

    /// The kit, as JSON, when the workflow runs for one. Secret
    /// references are included as references (`{env: NAME}`, …), never as
    /// values; inline values are `***`.
    pub fn kit(&self) -> Option<&Value> {
        self.wire.kit.as_ref()
    }

    /// Resolve `path` against [`Context::base_dir`].
    pub fn resolve(&self, path: &Path) -> PathBuf {
        if path.is_absolute() {
            path.to_owned()
        } else {
            self.wire.base_dir.join(path)
        }
    }

    /// Whether kiti asked the plugin to stop. Long operations should check
    /// it and return early; kiti kills the process after a grace period.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Send a log line to kiti (shown in kiti's log).
    pub fn log(&self, level: Level, message: impl fmt::Display) {
        send(
            &self.out,
            &json!({"jsonrpc": "2.0", "method": "log",
                    "params": {"level": level, "message": message.to_string()}}),
        );
    }

    pub fn info(&self, message: impl fmt::Display) {
        self.log(Level::Info, message);
    }

    pub fn warn(&self, message: impl fmt::Display) {
        self.log(Level::Warn, message);
    }

    pub fn debug(&self, message: impl fmt::Display) {
        self.log(Level::Debug, message);
    }

    /// Report progress; `fraction` is between 0 and 1 when known.
    pub fn progress(&self, message: impl fmt::Display, fraction: Option<f64>) {
        send(
            &self.out,
            &json!({"jsonrpc": "2.0", "method": "progress",
                    "params": {"message": message.to_string(), "fraction": fraction}}),
        );
    }
}

/// Type-erased [`Plugin`].
trait Erased: Send + Sync {
    fn describe(&self) -> Value;
    fn validate(&self, input: Value) -> Result<(), Error>;
    fn run(&self, ctx: &Context, input: Value) -> Result<Value, Error>;
}

struct Typed<P>(P);

fn parse<T: DeserializeOwned>(input: Value) -> Result<T, Error> {
    // `null` means "no input": an empty object, so all-default inputs work.
    let input = if input.is_null() { json!({}) } else { input };
    serde_json::from_value(input).map_err(Error::invalid_input)
}

impl<P: Plugin> Erased for Typed<P> {
    fn describe(&self) -> Value {
        json!({
            "name": P::NAME,
            "description": P::DESCRIPTION,
            "input": schemars::schema_for!(P::Input),
            "output": schemars::schema_for!(P::Output),
            "reusable": P::REUSABLE,
        })
    }

    fn validate(&self, input: Value) -> Result<(), Error> {
        self.0.validate(&parse::<P::Input>(input)?)
    }

    fn run(&self, ctx: &Context, input: Value) -> Result<Value, Error> {
        let input = parse::<P::Input>(input)?;
        self.0.validate(&input)?;
        let out = self.0.run(ctx, input)?;
        serde_json::to_value(out).map_err(|e| Error::fatal(format!("output: {e}")))
    }
}

/// Serves one or more plugins over stdin/stdout.
#[derive(Default)]
pub struct Server {
    plugins: BTreeMap<&'static str, Box<dyn Erased>>,
}

impl fmt::Debug for Server {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Server")
            .field("plugins", &self.plugins.keys().collect::<Vec<_>>())
            .finish()
    }
}

#[derive(Deserialize)]
struct Request {
    jsonrpc: String,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CallParams {
    plugin: String,
    #[serde(default)]
    input: Value,
    #[serde(default)]
    context: WireContext,
}

fn error_response(id: &Value, code: i64, kind: Option<ErrorKind>, message: &str) -> Value {
    let mut err = json!({"code": code, "message": message});
    if let Some(k) = kind {
        err["data"] = json!({"kind": k});
    }
    json!({"jsonrpc": "2.0", "id": id, "error": err})
}

impl Server {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a plugin. Panics when two plugins share a name (a programming
    /// error in the plugin executable).
    #[must_use]
    pub fn plugin<P: Plugin>(mut self, plugin: P) -> Self {
        let dup = self.plugins.insert(P::NAME, Box::new(Typed(plugin)));
        assert!(dup.is_none(), "plugin `{}` is added twice", P::NAME);
        self
    }

    /// Serve on stdin/stdout until stdin closes. Use as the return value
    /// of `main`.
    pub fn serve(self) -> ExitCode {
        let stdin = io::BufReader::new(io::stdin());
        match self.serve_io(stdin, io::stdout()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("kiti-plugin-sdk: {e}");
                ExitCode::FAILURE
            }
        }
    }

    /// Serve on the given streams until `input` ends (for tests and
    /// embedding).
    pub fn serve_io(
        self,
        input: impl BufRead + Send + 'static,
        output: impl Write + Send + 'static,
    ) -> io::Result<()> {
        let out: Sink = Arc::new(Mutex::new(Box::new(output)));
        let cancelled = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel::<io::Result<String>>();
        let flag = Arc::clone(&cancelled);
        // Reads ahead so `cancel` is noticed while a request is running.
        std::thread::spawn(move || {
            for line in input.lines() {
                if let Ok(l) = &line
                    && is_cancel(l)
                {
                    flag.store(true, Ordering::SeqCst);
                    continue;
                }
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        for line in rx {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Some(reply) = self.handle(&line, &out, &cancelled) {
                send(&out, &reply);
            }
        }
        Ok(())
    }

    fn handle(&self, line: &str, out: &Sink, cancelled: &Arc<AtomicBool>) -> Option<Value> {
        let value: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                return Some(error_response(
                    &Value::Null,
                    codes::PARSE_ERROR,
                    None,
                    &format!("parse error: {e}"),
                ));
            }
        };
        let id = value.get("id").cloned().unwrap_or(Value::Null);
        let req = match serde_json::from_value::<Request>(value) {
            Ok(r) if r.jsonrpc == "2.0" => r,
            _ => {
                return Some(error_response(
                    &id,
                    codes::INVALID_REQUEST,
                    None,
                    "not a JSON-RPC 2.0 request",
                ));
            }
        };
        // Notifications other than `cancel` (handled by the reader) are
        // ignored, as JSON-RPC requires.
        let id = req.id?;
        let result = match req.method.as_str() {
            "describe" => Ok(json!({
                "protocol": PROTOCOL_VERSION,
                "plugins": self.plugins.values().map(|p| p.describe()).collect::<Vec<_>>(),
            })),
            "validate" | "run" => self.call(&req.method, req.params, out, cancelled),
            other => {
                return Some(error_response(
                    &id,
                    codes::METHOD_NOT_FOUND,
                    None,
                    &format!("unknown method `{other}`"),
                ));
            }
        };
        Some(match result {
            Ok(v) => json!({"jsonrpc": "2.0", "id": id, "result": v}),
            Err(e) => error_response(&id, e.kind.code(), Some(e.kind), &e.message),
        })
    }

    fn call(
        &self,
        method: &str,
        params: Value,
        out: &Sink,
        cancelled: &Arc<AtomicBool>,
    ) -> Result<Value, Error> {
        let p: CallParams = serde_json::from_value(params)
            .map_err(|e| Error::invalid_input(format!("params: {e}")))?;
        let plugin = self
            .plugins
            .get(p.plugin.as_str())
            .ok_or_else(|| Error::fatal(format!("this executable has no plugin `{}`", p.plugin)))?;
        if method == "validate" {
            return plugin.validate(p.input).map(|()| Value::Null);
        }
        let ctx = Context {
            wire: p.context,
            out: Arc::clone(out),
            cancelled: Arc::clone(cancelled),
        };
        catch_unwind(AssertUnwindSafe(|| plugin.run(&ctx, p.input)))
            .unwrap_or_else(|_| Err(Error::fatal("the plugin panicked")))
    }
}

fn is_cancel(line: &str) -> bool {
    serde_json::from_str::<Value>(line).is_ok_and(|v| {
        v.get("method").and_then(Value::as_str) == Some("cancel") && v.get("id").is_none()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct In {
        n: u32,
    }

    struct Double;

    impl Plugin for Double {
        type Input = In;
        type Output = u32;
        const NAME: &'static str = "t.double";
        const DESCRIPTION: &'static str = "Double n.";

        fn validate(&self, input: &In) -> Result<(), Error> {
            if input.n > 100 {
                return Err(Error::invalid_input("n is too big"));
            }
            Ok(())
        }

        fn run(&self, ctx: &Context, input: In) -> Result<u32, Error> {
            ctx.info(format!("step {}", ctx.step()));
            if input.n == 13 {
                return Err(Error::retryable("unlucky"));
            }
            Ok(input.n * 2)
        }
    }

    #[derive(Clone, Default)]
    struct Buf(Arc<Mutex<Vec<u8>>>);

    impl Write for Buf {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn exchange(lines: &[&str]) -> Vec<Value> {
        let buf = Buf::default();
        let input = io::Cursor::new(lines.join("\n").into_bytes());
        Server::new()
            .plugin(Double)
            .serve_io(input, buf.clone())
            .unwrap();
        let bytes = buf.0.lock().unwrap().clone();
        String::from_utf8(bytes)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn describe_lists_plugins_with_schemas() {
        let r =
            exchange(&[r#"{"jsonrpc":"2.0","id":1,"method":"describe","params":{"protocol":1}}"#]);
        assert_eq!(r[0]["id"], 1);
        let d = &r[0]["result"];
        assert_eq!(d["protocol"], 1);
        assert_eq!(d["plugins"][0]["name"], "t.double");
        assert_eq!(d["plugins"][0]["reusable"], true);
        assert_eq!(
            d["plugins"][0]["input"]["properties"]["n"]["type"],
            "integer"
        );
    }

    #[test]
    fn run_logs_and_answers() {
        let r = exchange(&[
            r#"{"jsonrpc":"2.0","id":7,"method":"run","params":{"plugin":"t.double","input":{"n":4},"context":{"step":"s1","extra":1}}}"#,
        ]);
        assert_eq!(r[0]["method"], "log");
        assert_eq!(r[0]["params"]["message"], "step s1");
        assert_eq!(r[1]["id"], 7);
        assert_eq!(r[1]["result"], 8);
    }

    #[test]
    fn errors_carry_their_kind() {
        let r = exchange(&[
            r#"{"jsonrpc":"2.0","id":1,"method":"run","params":{"plugin":"t.double","input":{"n":13}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"validate","params":{"plugin":"t.double","input":{"n":101}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"validate","params":{"plugin":"t.double","input":{"x":1}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"run","params":{"plugin":"t.nope"}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"frobnicate"}"#,
            r"not json",
            r#"{"jsonrpc":"2.0","method":"log"}"#,
            r#"{"jsonrpc":"2.0","id":6,"method":"validate","params":{"plugin":"t.double","input":{"n":1}}}"#,
        ]);
        let r: Vec<_> = r
            .into_iter()
            .filter(|m| m.get("method").is_none())
            .collect();
        assert_eq!(r[0]["error"]["code"], codes::RETRYABLE);
        assert_eq!(r[0]["error"]["data"]["kind"], "retryable");
        assert_eq!(r[1]["error"]["data"]["kind"], "invalidInput");
        assert_eq!(r[1]["error"]["message"], "n is too big");
        assert_eq!(r[2]["error"]["data"]["kind"], "invalidInput");
        assert_eq!(r[3]["error"]["data"]["kind"], "fatal");
        assert_eq!(r[4]["error"]["code"], codes::METHOD_NOT_FOUND);
        assert_eq!(r[5]["error"]["code"], codes::PARSE_ERROR);
        // The notification got no answer.
        assert_eq!(r[6]["id"], 6);
        assert_eq!(r[6]["result"], Value::Null);
        assert_eq!(r.len(), 7);
    }

    #[test]
    fn cancel_sets_the_flag() {
        assert!(is_cancel(r#"{"jsonrpc":"2.0","method":"cancel"}"#));
        assert!(!is_cancel(r#"{"jsonrpc":"2.0","id":1,"method":"cancel"}"#));
        assert!(!is_cancel("cancel"));
    }
}

// SPDX-License-Identifier: Apache-2.0
//! External plugins: executables speaking the kiti plugin protocol.
//!
//! Protocol version [`PROTOCOL_VERSION`] (reference: `doc/plugins.md`):
//! newline-delimited JSON-RPC 2.0 on the child's stdin/stdout; stderr is
//! free-form log text. Methods are `describe`, `validate` and `run`
//! (kiti → plugin); `log` and `progress` are notifications from the plugin
//! and `cancel` a notification from kiti.
//!
//! Every call starts a fresh process: no state survives between calls.
//! Before each start the file's SHA-256 is compared with the pinned digest;
//! the child gets a cleared environment and runs in a directory of its own
//! (`<workspace>/.kiti/run/plugins/<workflow>/<step>` for `run`).

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use kiti_exec::EndOnDrop;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio_util::sync::CancellationToken;

use crate::{Plugin, PluginContext, PluginError, PluginErrorKind, PluginInfo, PluginOrigin};

/// Protocol version kiti speaks.
pub const PROTOCOL_VERSION: u64 = 1;

/// Namespaces of the built-in plugins; external plugins may not use them.
pub const RESERVED_NAMESPACES: [&str; 10] = [
    "core", "day0", "executor", "cluster", "service", "os", "image", "pki", "catalog", "kiti",
];

/// How long `describe` and `validate` may take.
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(30);

/// After `cancel` (or once it answered), how long the process may take to
/// exit before it is killed.
pub const CANCEL_GRACE: Duration = Duration::from_secs(5);

/// Starts `$0` with SIGINT ignored: a Ctrl-C in the terminal then reaches a
/// plugin only as `cancel`. The variables are the shell's own.
const IGNORE_SIGINT: &str = "trap '' INT; unset PWD OLDPWD; exec \"$0\"";

/// Longest accepted protocol line (bytes).
const MAX_MESSAGE: usize = 16 << 20;
/// Longest forwarded log line (bytes); longer lines are cut.
const MAX_LOG_LINE: usize = 4096;
/// Log lines forwarded per call and stream; the rest are dropped.
const MAX_LOG_LINES: usize = 1000;
/// Stderr lines kept to explain a crash.
const STDERR_TAIL: usize = 5;

/// Environment variables passed through to plugins (plus `LC_*`).
const ENV_ALLOW: [&str; 4] = ["PATH", "HOME", "LANG", "TMPDIR"];

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum ExternalError {
    #[error("cannot read plugin executable {path}")]
    #[diagnostic(code(kiti::plugin::io))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("plugin executable {path} has sha256 {actual}, but {expected} is pinned")]
    #[diagnostic(
        code(kiti::plugin::digest),
        help("the file changed; check where it came from, then update the pinned sha256")
    )]
    Digest {
        path: PathBuf,
        expected: String,
        actual: String,
    },
    #[error("plugin executable {path}: {message}")]
    #[diagnostic(code(kiti::plugin::protocol))]
    Protocol { path: PathBuf, message: String },
}

/// A plugin executable pinned by digest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Executable {
    path: PathBuf,
    sha256: String,
}

impl Executable {
    /// `path` must name the file itself (it is never looked up in `PATH`);
    /// it is made absolute. `sha256` is the lowercase hex digest.
    pub fn new(path: &Path, sha256: &str) -> Result<Self, ExternalError> {
        let path = std::fs::canonicalize(path).map_err(|source| ExternalError::Io {
            path: path.to_owned(),
            source,
        })?;
        Ok(Self {
            path,
            sha256: sha256.to_ascii_lowercase(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// Compare the file's digest with the pinned one.
    pub async fn verify(&self) -> Result<(), ExternalError> {
        let data = tokio::fs::read(&self.path)
            .await
            .map_err(|source| ExternalError::Io {
                path: self.path.clone(),
                source,
            })?;
        let actual = hex::encode(Sha256::digest(&data));
        if actual == self.sha256 {
            Ok(())
        } else {
            Err(ExternalError::Digest {
                path: self.path.clone(),
                expected: self.sha256.clone(),
                actual,
            })
        }
    }

    /// Ask the executable which plugins it provides.
    pub async fn describe(&self) -> Result<Vec<External>, ExternalError> {
        let protocol = |message: String| ExternalError::Protocol {
            path: self.path.clone(),
            message,
        };
        let me = Arc::new(self.clone());
        let label = self.path.display().to_string();
        let answer = tokio::time::timeout(QUERY_TIMEOUT, async {
            let mut s = Session::start(&me, Path::new("/"), &[], &label, false)
                .await
                .map_err(|e| protocol(e.chain()))?;
            let r = s
                .call("describe", json!({"protocol": PROTOCOL_VERSION}), None)
                .await;
            s.finish().await;
            r.map_err(|e| protocol(format!("describe: {}", e.chain())))
        })
        .await
        .map_err(|_| {
            protocol(format!(
                "describe: no answer in {}s",
                QUERY_TIMEOUT.as_secs()
            ))
        })??;

        let version = answer.get("protocol").and_then(Value::as_u64);
        if version != Some(PROTOCOL_VERSION) {
            return Err(protocol(format!(
                "speaks protocol {}, kiti speaks {PROTOCOL_VERSION}",
                version.map_or_else(|| "(none)".to_owned(), |v| v.to_string())
            )));
        }
        let Some(list) = answer.get("plugins").and_then(Value::as_array) else {
            return Err(protocol("describe: `plugins` must be a list".into()));
        };
        list.iter()
            .map(|d| External::from_description(&me, d).map_err(&protocol))
            .collect()
    }
}

/// Load the plugins of the executable at `path`, after checking its digest.
pub async fn load(path: &Path, sha256: &str) -> Result<Vec<External>, ExternalError> {
    let exe = Executable::new(path, sha256)?;
    exe.verify().await?;
    exe.describe().await
}

/// One plugin provided by an [`Executable`].
#[derive(Clone)]
pub struct External {
    exe: Arc<Executable>,
    info: PluginInfo,
    validator: Arc<jsonschema::Validator>,
}

impl std::fmt::Debug for External {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("External")
            .field("name", &self.info.name)
            .field("path", &self.exe.path)
            .finish_non_exhaustive()
    }
}

fn schema(d: &Value, key: &str) -> Result<schemars::Schema, String> {
    match d.get(key) {
        None => Ok(schemars::json_schema!(true)),
        Some(v) => schemars::Schema::try_from(v.clone())
            .map_err(|_| format!("`{key}` must be a JSON Schema (an object or a boolean)")),
    }
}

impl External {
    fn from_description(exe: &Arc<Executable>, d: &Value) -> Result<Self, String> {
        let name = d
            .get("name")
            .and_then(Value::as_str)
            .ok_or("describe: every plugin needs a `name`")?;
        let input = schema(d, "input").map_err(|e| format!("{name}: {e}"))?;
        let validator = jsonschema::validator_for(input.as_value())
            .map_err(|e| format!("{name}: invalid input schema: {e}"))?;
        let info = PluginInfo {
            name: name.to_owned(),
            description: d
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            input,
            output: schema(d, "output").map_err(|e| format!("{name}: {e}"))?,
            reusable: d.get("reusable").and_then(Value::as_bool).unwrap_or(true),
            origin: PluginOrigin::External {
                path: exe.path.clone(),
                sha256: exe.sha256.clone(),
            },
        };
        Ok(Self {
            exe: Arc::clone(exe),
            info,
            validator: Arc::new(validator),
        })
    }

    pub fn into_plugin(self) -> Arc<dyn Plugin> {
        Arc::new(self)
    }

    /// Ask the plugin itself whether `input` is acceptable (after the
    /// schema check). Starts the executable once.
    pub async fn check(&self, input: &Value) -> Result<(), PluginError> {
        let input = normalize(input.clone());
        self.check_schema(&input)?;
        let params = json!({"plugin": self.info.name, "input": input});
        let call = async {
            let mut s =
                Session::start(&self.exe, Path::new("/"), &[], &self.info.name, false).await?;
            let r = s.call("validate", params, None).await;
            s.finish().await;
            r.map(drop)
        };
        tokio::time::timeout(QUERY_TIMEOUT, call)
            .await
            .unwrap_or_else(|_| {
                Err(PluginError::fatal(format!(
                    "validate: no answer in {}s",
                    QUERY_TIMEOUT.as_secs()
                )))
            })
    }

    fn check_schema(&self, input: &Value) -> Result<(), PluginError> {
        let errors: Vec<String> = self
            .validator
            .iter_errors(input)
            .take(5)
            .map(|e| {
                let at = e.instance_path().to_string();
                if at.is_empty() {
                    e.to_string()
                } else {
                    format!("{at}: {e}")
                }
            })
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(PluginError::invalid_input(errors.join("; ")))
        }
    }
}

/// `null` means "no input", like for built-in plugins.
fn normalize(input: Value) -> Value {
    if input.is_null() { json!({}) } else { input }
}

fn absolute(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_owned())
}

#[async_trait]
impl Plugin for External {
    fn info(&self) -> PluginInfo {
        self.info.clone()
    }

    fn validate(&self, input: &Value) -> Result<(), PluginError> {
        self.check_schema(&normalize(input.clone()))
    }

    async fn run(&self, ctx: &PluginContext, input: Value) -> Result<Value, PluginError> {
        let input = normalize(input);
        self.check_schema(&input)?;
        let workspace = absolute(ctx.workspace.root());
        let work_dir = absolute(&ctx.workspace.run_dir())
            .join("plugins")
            .join(&ctx.workflow)
            .join(&ctx.step);
        create_private_dir(&work_dir)
            .map_err(|e| PluginError::fatal(format!("{}: {e}", work_dir.display())))?;
        let kit = match &ctx.kit {
            // Secret references serialize as references; inline values as `***`.
            Some(k) => {
                serde_json::to_value(&k.kit).map_err(|e| PluginError::fatal(format!("kit: {e}")))?
            }
            None => Value::Null,
        };
        let context = json!({
            "workflow": ctx.workflow,
            "step": ctx.step,
            "workDir": work_dir,
            "workspace": workspace,
            "cacheDir": absolute(&ctx.workspace.cache_dir()),
            "baseDir": absolute(&ctx.base_dir),
            "kit": kit,
        });
        let env = [
            ("KITI_WORKFLOW", ctx.workflow.clone()),
            ("KITI_STEP", ctx.step.clone()),
        ];
        let label = format!("{} ({})", self.info.name, ctx.step);
        let mut s = Session::start(&self.exe, &work_dir, &env, &label, true).await?;
        let params = json!({"plugin": self.info.name, "input": input, "context": context});
        let r = s.call("run", params, Some(&ctx.cancel)).await;
        s.finish().await;
        r
    }
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// The environment of a plugin process: an allowlist of kiti's own
/// variables plus the protocol's `KITI_*` variables.
fn child_env(extra: &[(&str, String)]) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(k, _)| {
            k.to_str()
                .is_some_and(|k| ENV_ALLOW.contains(&k) || k.starts_with("LC_"))
        })
        .collect();
    env.push((
        "KITI_PLUGIN_PROTOCOL".into(),
        PROTOCOL_VERSION.to_string().into(),
    ));
    env.extend(
        extra
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v))),
    );
    env
}

/// Read one `\n`-terminated line into `buf` (without the newline).
/// Cancel-safe: a partial line stays in `buf`. Lines longer than `max`
/// fail with `InvalidData`, or, with `cut`, are truncated.
async fn read_line(
    r: &mut (impl AsyncBufRead + Unpin),
    buf: &mut Vec<u8>,
    max: usize,
    cut: bool,
) -> std::io::Result<Option<Vec<u8>>> {
    loop {
        let avail = r.fill_buf().await?;
        if avail.is_empty() {
            return Ok((!buf.is_empty()).then(|| std::mem::take(buf)));
        }
        let (chunk, done) = match avail.iter().position(|&b| b == b'\n') {
            Some(i) => (&avail[..i], Some(i + 1)),
            None => (avail, None),
        };
        let room = (max + 1).saturating_sub(buf.len());
        buf.extend_from_slice(&chunk[..chunk.len().min(room)]);
        let used = done.unwrap_or(avail.len());
        r.consume(used);
        if buf.len() > max {
            if !cut {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("line longer than {max} bytes"),
                ));
            }
            buf.truncate(max);
        }
        if done.is_some() {
            return Ok(Some(std::mem::take(buf)));
        }
    }
}

fn log_line(label: &str, level: &str, message: &str) {
    match level {
        "error" => tracing::error!(target: "kiti::plugin", plugin = %label, "{message}"),
        "warn" => tracing::warn!(target: "kiti::plugin", plugin = %label, "{message}"),
        "debug" => tracing::debug!(target: "kiti::plugin", plugin = %label, "{message}"),
        "trace" => tracing::trace!(target: "kiti::plugin", plugin = %label, "{message}"),
        _ => tracing::info!(target: "kiti::plugin", plugin = %label, "{message}"),
    }
}

fn clip(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// One running plugin process.
struct Session {
    child: Child,
    processes: EndOnDrop,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    partial: Vec<u8>,
    label: String,
    next_id: u64,
    logs: usize,
    tail: Arc<Mutex<VecDeque<String>>>,
    stderr: tokio::task::JoinHandle<()>,
}

impl Session {
    /// `cancellable` calls outlive a Ctrl-C, to be sent `cancel`.
    async fn start(
        exe: &Executable,
        cwd: &Path,
        env: &[(&str, String)],
        label: &str,
        cancellable: bool,
    ) -> Result<Self, PluginError> {
        exe.verify()
            .await
            .map_err(|e| PluginError::fatal(e.to_string()))?;
        let mut command = if cancellable {
            let mut sh = Command::new("/bin/sh");
            sh.args(["-c", IGNORE_SIGINT]).arg(&exe.path);
            sh
        } else {
            Command::new(&exe.path)
        };
        let mut child = command
            .env_clear()
            .envs(child_env(env))
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Otherwise `EndOnDrop` does it.
            .kill_on_drop(!EndOnDrop::supported())
            .spawn()
            .map_err(|e| {
                PluginError::fatal(format!("cannot start {}", exe.path.display())).with_source(e)
            })?;
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().expect("piped"));
        let stderr = child.stderr.take().expect("piped");
        let tail = Arc::new(Mutex::new(VecDeque::new()));
        let (t, l) = (Arc::clone(&tail), label.to_owned());
        let stderr = tokio::spawn(async move {
            let mut r = BufReader::new(stderr);
            let mut buf = Vec::new();
            let count = AtomicUsize::new(0);
            while let Ok(Some(line)) = read_line(&mut r, &mut buf, MAX_LOG_LINE, true).await {
                let line = String::from_utf8_lossy(&line).trim_end().to_owned();
                match count.fetch_add(1, Ordering::Relaxed) {
                    n if n < MAX_LOG_LINES => log_line(&l, "info", &line),
                    n if n == MAX_LOG_LINES => {
                        log_line(&l, "warn", "too much stderr output; dropping the rest");
                    }
                    _ => {}
                }
                let mut tail = t.lock().expect("stderr tail");
                if tail.len() == STDERR_TAIL {
                    tail.pop_front();
                }
                tail.push_back(line);
            }
        });
        Ok(Self {
            processes: EndOnDrop::new(child.id()),
            child,
            stdin,
            stdout,
            partial: Vec::new(),
            label: label.to_owned(),
            next_id: 1,
            logs: 0,
            tail,
            stderr,
        })
    }

    async fn send(&mut self, msg: &Value) -> std::io::Result<()> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| std::io::Error::other("stdin is closed"))?;
        let mut line = serde_json::to_vec(msg).expect("JSON values serialize");
        line.push(b'\n');
        stdin.write_all(&line).await?;
        stdin.flush().await
    }

    /// Send a request and wait for its answer, handling notifications.
    /// When `cancel` fires, the plugin is sent `cancel` and given
    /// [`CANCEL_GRACE`] to answer before it is killed.
    async fn call(
        &mut self,
        method: &str,
        params: Value,
        cancel: Option<&CancellationToken>,
    ) -> Result<Value, PluginError> {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if let Err(e) = self.send(&req).await {
            return Err(self.died(&format!("cannot send `{method}`: {e}")).await);
        }
        let never = CancellationToken::new();
        let cancel = cancel.unwrap_or(&never);
        let mut deadline: Option<tokio::time::Instant> = None;
        loop {
            let line = tokio::select! {
                l = read_line(&mut self.stdout, &mut self.partial, MAX_MESSAGE, false) => l,
                () = cancel.cancelled(), if deadline.is_none() => {
                    tracing::debug!(plugin = %self.label, "cancelling");
                    // A plugin that already closed stdin gets killed below.
                    let _ = self.send(&json!({"jsonrpc": "2.0", "method": "cancel"})).await;
                    deadline = Some(tokio::time::Instant::now() + CANCEL_GRACE);
                    continue;
                }
                () = async {
                    match deadline {
                        Some(d) => tokio::time::sleep_until(d).await,
                        None => std::future::pending().await,
                    }
                } => {
                    self.kill();
                    return Err(PluginError::fatal("cancelled"));
                }
            };
            let line = match line {
                Ok(Some(l)) => l,
                Ok(None) => return Err(self.died("closed stdout without answering").await),
                Err(e) => return Err(self.protocol(&format!("reading stdout: {e}"))),
            };
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let msg: Value = match serde_json::from_slice(&line) {
                Ok(v) => v,
                Err(e) => {
                    let text = String::from_utf8_lossy(&line);
                    return Err(self.protocol(&format!("not JSON ({e}): {}", clip(&text, 200))));
                }
            };
            if msg.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
                return Err(self.protocol("message without `\"jsonrpc\": \"2.0\"`"));
            }
            match (msg.get("id"), msg.get("method")) {
                (None, Some(m)) => {
                    self.notification(m.as_str().unwrap_or_default(), &msg);
                }
                (Some(got), None) if got.as_u64() == Some(id) => {
                    let r = answer(&msg);
                    if deadline.is_some() && r.is_err() {
                        return Err(PluginError::fatal("cancelled"));
                    }
                    return r;
                }
                (Some(got), None) => {
                    return Err(self.protocol(&format!("answer to unknown request id {got}")));
                }
                (_, Some(_)) => {
                    return Err(self.protocol("plugins may not send requests to kiti"));
                }
                (None, None) => {
                    return Err(self.protocol("message is neither answer nor notification"));
                }
            }
        }
    }

    fn notification(&mut self, method: &str, msg: &Value) {
        self.logs += 1;
        if self.logs > MAX_LOG_LINES {
            if self.logs == MAX_LOG_LINES + 1 {
                log_line(
                    &self.label,
                    "warn",
                    "too many log messages; dropping the rest",
                );
            }
            return;
        }
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let text = |k: &str| params.get(k).and_then(Value::as_str).unwrap_or_default();
        match method {
            "log" => {
                log_line(
                    &self.label,
                    text("level"),
                    clip(text("message"), MAX_LOG_LINE),
                );
            }
            "progress" => {
                let message = clip(text("message"), MAX_LOG_LINE);
                let message = match params.get("fraction").and_then(Value::as_f64) {
                    Some(f) => format!("{message} ({:.0}%)", (f * 100.0).clamp(0.0, 100.0)),
                    None => message.to_owned(),
                };
                log_line(&self.label, "info", &message);
            }
            other => tracing::debug!(plugin = %self.label, "ignoring notification `{other}`"),
        }
    }

    /// Kill the plugin and what it started.
    fn kill(&mut self) {
        if !self.processes.end() {
            let _ = self.child.start_kill();
        }
    }

    fn protocol(&mut self, message: &str) -> PluginError {
        self.kill();
        PluginError::fatal(format!("{}: protocol error: {message}", self.label))
    }

    /// The process stopped talking: report how it ended and its last
    /// stderr line.
    async fn died(&mut self, what: &str) -> PluginError {
        let status = if let Ok(Ok(s)) = tokio::time::timeout(CANCEL_GRACE, self.child.wait()).await
        {
            s.to_string()
        } else {
            self.kill();
            "still running".to_owned()
        };
        // Let the stderr reader drain what the process wrote last.
        self.drain_stderr().await;
        let last = self
            .tail
            .lock()
            .expect("stderr tail")
            .back()
            .map(|l| {
                let l = kiti_core::redact::redact(l);
                format!("; last stderr line: {}", clip(&l, 300))
            })
            .unwrap_or_default();
        PluginError::fatal(format!("{}: {what} ({status}){last}", self.label))
    }

    /// Give the stderr reader a moment to forward the last lines.
    async fn drain_stderr(&mut self) {
        if !self.stderr.is_finished() {
            let _ = tokio::time::timeout(Duration::from_millis(500), &mut self.stderr).await;
        }
    }

    /// Close stdin and wait for the process to exit; kill it after
    /// [`CANCEL_GRACE`].
    async fn finish(mut self) {
        drop(self.stdin.take());
        match tokio::time::timeout(CANCEL_GRACE, self.child.wait()).await {
            Ok(Ok(s)) if !s.success() => {
                tracing::debug!(plugin = %self.label, "plugin exited with {s}");
            }
            Ok(_) => {}
            Err(_) => {
                tracing::warn!(plugin = %self.label, "plugin did not exit; killing it");
                self.kill();
                let _ = self.child.wait().await;
            }
        }
        self.processes.release();
        self.drain_stderr().await;
    }
}

/// Map a JSON-RPC answer to the plugin's result.
fn answer(msg: &Value) -> Result<Value, PluginError> {
    if let Some(e) = msg.get("error") {
        let code = e.get("code").and_then(Value::as_i64).unwrap_or_default();
        let kind = match e.pointer("/data/kind").and_then(Value::as_str) {
            Some("invalidInput") => PluginErrorKind::InvalidInput,
            Some("retryable") => PluginErrorKind::Retryable,
            Some(_) => PluginErrorKind::Fatal,
            None => match code {
                -32602 => PluginErrorKind::InvalidInput,
                -32001 => PluginErrorKind::Retryable,
                _ => PluginErrorKind::Fatal,
            },
        };
        let message = e
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("plugin failed without a message");
        return Err(PluginError::new(kind, clip(message, MAX_LOG_LINE)));
    }
    msg.get("result").cloned().ok_or_else(|| {
        PluginError::fatal("protocol error: answer has neither `result` nor `error`")
    })
}

#[cfg(test)]
mod tests;

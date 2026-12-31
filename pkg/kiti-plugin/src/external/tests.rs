// SPDX-License-Identifier: Apache-2.0
//! Protocol tests against small `/bin/sh` plugins.

use std::time::Instant;

use kiti_core::Workspace;

use super::*;
use crate::{Registry, RegistryError};

const DESCRIBE: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"protocol":1,"plugins":[{"name":"t.x","description":"test","input":{"type":"object","properties":{"n":{"type":"integer"}},"additionalProperties":false},"reusable":false}]}}"#;

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    /// A plugin answering `describe` with `describe` and running `run`
    /// (shell code) for `run` requests and `cancel` for `cancel`.
    fn script(&self, name: &str, describe: &str, run: &str, cancel: &str) -> (PathBuf, String) {
        let text = format!(
            "#!/bin/sh\nwhile IFS= read -r line; do\n  case \"$line\" in\n    \
             *'\"describe\"'*) printf '%s\\n' '{describe}' ;;\n    \
             *'\"validate\"'*) printf '%s\\n' '{{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{{\"code\":-32602,\"message\":\"no\"}}}}' ;;\n    \
             *'\"run\"'*) {run} ;;\n    \
             *'\"cancel\"'*) {cancel} ;;\n  esac\ndone\n"
        );
        let path = self.dir.path().join(name);
        std::fs::write(&path, &text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        (path, hex::encode(Sha256::digest(text.as_bytes())))
    }

    async fn plugin(&self, run: &str) -> External {
        self.plugin_with(run, ":").await
    }

    async fn plugin_with(&self, run: &str, cancel: &str) -> External {
        let (path, sha) = self.script("p.sh", DESCRIBE, run, cancel);
        load(&path, &sha).await.unwrap().remove(0)
    }

    fn ctx(&self) -> PluginContext {
        PluginContext {
            workspace: Workspace::new(self.dir.path().join("ws")),
            kit: None,
            base_dir: self.dir.path().to_owned(),
            workflow: "wf".into(),
            step: "s".into(),
            cancel: CancellationToken::new(),
            notifier: None,
        }
    }
}

fn reply(json: &str) -> String {
    format!("printf '%s\\n' '{json}'")
}

#[tokio::test]
async fn describe_and_run() {
    let f = Fixture::new();
    let run = format!(
        "{}; echo 'from stderr' >&2; {}",
        reply(r#"{"jsonrpc":"2.0","method":"log","params":{"level":"warn","message":"hi"}}"#),
        reply(r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#)
    );
    let p = f.plugin(&run).await;
    let info = p.info();
    assert_eq!(info.name, "t.x");
    assert!(!info.reusable);
    assert!(matches!(info.origin, PluginOrigin::External { .. }));
    let out = p.run(&f.ctx(), json!({"n": 1})).await.unwrap();
    assert_eq!(out, json!({"ok": true}));
}

#[tokio::test]
async fn inputs_are_checked_against_the_schema() {
    let f = Fixture::new();
    let p = f.plugin(":").await;
    assert!(p.validate(&json!({"n": 1})).is_ok());
    assert!(p.validate(&Value::Null).is_ok());
    let e = p.validate(&json!({"n": "x"})).unwrap_err();
    assert_eq!(e.kind, PluginErrorKind::InvalidInput);
    assert!(e.message.contains("/n"), "{}", e.message);
    let e = p.run(&f.ctx(), json!({"m": 1})).await.unwrap_err();
    assert_eq!(e.kind, PluginErrorKind::InvalidInput);
    // The plugin's own `validate` is asked by `check`.
    let e = p.check(&json!({"n": 1})).await.unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (PluginErrorKind::InvalidInput, "no")
    );
}

#[tokio::test]
async fn errors_map_to_kinds() {
    let f = Fixture::new();
    for (answer, kind) in [
        (
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"m","data":{"kind":"retryable"}}}"#,
            PluginErrorKind::Retryable,
        ),
        (
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"m"}}"#,
            PluginErrorKind::InvalidInput,
        ),
        (
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32001,"message":"m"}}"#,
            PluginErrorKind::Retryable,
        ),
        (
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":7,"message":"m"}}"#,
            PluginErrorKind::Fatal,
        ),
    ] {
        let p = f.plugin(&reply(answer)).await;
        let e = p.run(&f.ctx(), json!({})).await.unwrap_err();
        assert_eq!((e.kind, e.message.as_str()), (kind, "m"), "{answer}");
    }
}

#[tokio::test]
async fn protocol_violations_are_fatal() {
    let f = Fixture::new();
    for (run, want) in [
        ("echo 'not json'".to_owned(), "not JSON"),
        (reply(r#"{"id":1,"result":1}"#), "jsonrpc"),
        (
            reply(r#"{"jsonrpc":"2.0","id":9,"result":1}"#),
            "unknown request id",
        ),
        (
            reply(r#"{"jsonrpc":"2.0","id":1}"#),
            "neither `result` nor `error`",
        ),
        ("echo boom >&2; exit 3".to_owned(), "exit status: 3"),
    ] {
        let p = f.plugin(&run).await;
        let e = p.run(&f.ctx(), json!({})).await.unwrap_err();
        assert_eq!(e.kind, PluginErrorKind::Fatal, "{run}");
        assert!(e.message.contains(want), "{run}: {}", e.message);
    }
    let p = f.plugin("echo boom >&2; exit 3").await;
    let e = p.run(&f.ctx(), json!({})).await.unwrap_err();
    assert!(
        e.message.contains("last stderr line: boom"),
        "{}",
        e.message
    );
}

#[tokio::test]
async fn describe_is_checked() {
    let f = Fixture::new();
    for (describe, want) in [
        (
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocol":2,"plugins":[]}}"#,
            "protocol 2",
        ),
        (
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocol":1}}"#,
            "`plugins`",
        ),
        (
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocol":1,"plugins":[{"name":"t.y","input":3}]}}"#,
            "JSON Schema",
        ),
        ("garbage", "not JSON"),
    ] {
        let (path, sha) = f.script("d.sh", describe, ":", ":");
        let e = load(&path, &sha).await.unwrap_err();
        assert!(e.to_string().contains(want), "{describe}: {e}");
    }
}

#[tokio::test]
async fn wrong_digest_is_refused_before_every_start() {
    let f = Fixture::new();
    let (path, sha) = f.script("p.sh", DESCRIBE, ":", ":");
    let e = load(&path, &"0".repeat(64)).await.unwrap_err();
    assert!(matches!(e, ExternalError::Digest { .. }), "{e}");
    let p = load(&path, &sha).await.unwrap().remove(0);
    // Replaced after loading: the next start is refused.
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("# changed\n");
    std::fs::write(&path, text).unwrap();
    let e = p.run(&f.ctx(), json!({})).await.unwrap_err();
    assert!(e.message.contains("is pinned"), "{}", e.message);
}

#[tokio::test]
async fn reserved_namespaces_and_collisions() {
    let f = Fixture::new();
    let describe = DESCRIBE.replace("t.x", "core.evil");
    let (path, sha) = f.script("c.sh", &describe, ":", ":");
    let p = load(&path, &sha).await.unwrap().remove(0);
    let mut r = Registry::new();
    assert!(matches!(
        r.register(p.into_plugin()),
        Err(RegistryError::Reserved(_))
    ));
    let p = f.plugin(":").await;
    r.register(p.clone().into_plugin()).unwrap();
    assert!(matches!(
        r.register(p.into_plugin()),
        Err(RegistryError::Duplicate(_))
    ));
}

#[tokio::test]
async fn environment_is_cleared_and_cwd_is_the_step_dir() {
    let f = Fixture::new();
    let run = format!(
        "env > env.txt; {}",
        reply(r#"{"jsonrpc":"2.0","id":1,"result":null}"#)
    );
    let p = f.plugin(&run).await;
    let ctx = f.ctx();
    assert_eq!(p.run(&ctx, json!({})).await.unwrap(), Value::Null);
    let dir = absolute(&ctx.workspace.run_dir()).join("plugins/wf/s");
    let env = std::fs::read_to_string(dir.join("env.txt")).unwrap();
    assert!(env.contains("KITI_STEP=s\n"), "{env}");
    assert!(env.contains("KITI_WORKFLOW=wf\n"), "{env}");
    assert!(env.contains("KITI_PLUGIN_PROTOCOL=1\n"), "{env}");
    // Cargo sets these for the test process; the plugin must not see them.
    assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
    assert!(!env.contains("CARGO_"), "{env}");
    for line in env.lines() {
        let key = line.split('=').next().unwrap();
        assert!(
            ENV_ALLOW.contains(&key)
                || key.starts_with("LC_")
                || key.starts_with("KITI_")
                // Set by the shell itself.
                || ["PWD", "SHLVL", "_", "OLDPWD"].contains(&key),
            "{line}"
        );
    }
}

#[tokio::test]
async fn cancel_is_sent_and_answered() {
    let f = Fixture::new();
    let p = f
        .plugin_with(
            ":",
            &reply(r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"stopped"}}"#),
        )
        .await;
    let ctx = f.ctx();
    let token = ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        token.cancel();
    });
    let start = Instant::now();
    let e = p.run(&ctx, json!({})).await.unwrap_err();
    assert_eq!(e.message, "cancelled");
    assert!(start.elapsed() < CANCEL_GRACE, "{:?}", start.elapsed());
}

#[tokio::test]
async fn unresponsive_plugin_is_killed_after_the_grace_period() {
    let f = Fixture::new();
    let p = f.plugin("echo $$ > pid; exec sleep 60").await;
    let ctx = f.ctx();
    let token = ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        token.cancel();
    });
    let start = Instant::now();
    let e = p.run(&ctx, json!({})).await.unwrap_err();
    assert_eq!(e.message, "cancelled");
    let took = start.elapsed();
    assert!(took >= CANCEL_GRACE && took < CANCEL_GRACE * 3, "{took:?}");
    let pid = std::fs::read_to_string(absolute(&ctx.workspace.run_dir()).join("plugins/wf/s/pid"))
        .unwrap();
    assert!(!Path::new(&format!("/proc/{}", pid.trim())).exists());
}

#[tokio::test]
async fn dropping_a_call_kills_the_process() {
    // The engine's step timeout drops the future.
    let f = Fixture::new();
    let p = f.plugin("echo $$ > pid; exec sleep 60").await;
    let ctx = f.ctx();
    let r = tokio::time::timeout(Duration::from_millis(500), p.run(&ctx, json!({}))).await;
    assert!(r.is_err());
    let pid_file = absolute(&ctx.workspace.run_dir()).join("plugins/wf/s/pid");
    let pid = std::fs::read_to_string(pid_file).unwrap();
    let proc_dir = PathBuf::from(format!("/proc/{}", pid.trim()));
    let start = Instant::now();
    // Reaped by tokio's orphan reaper; a zombie still has /proc entry, so
    // look at its state.
    loop {
        let state = std::fs::read_to_string(proc_dir.join("stat")).unwrap_or_default();
        let gone = state.is_empty() || state.split_whitespace().nth(2) == Some("Z");
        if gone {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "{state}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Whether the process whose number is in `file` runs.
fn runs(file: &Path) -> bool {
    let pid = std::fs::read_to_string(file).unwrap();
    std::fs::read_to_string(format!("/proc/{}/stat", pid.trim())).is_ok_and(|s| !s.contains(") Z "))
}

#[tokio::test]
async fn a_killed_plugin_takes_its_children_with_it() {
    let f = Fixture::new();
    let p = f.plugin("sleep 60 & echo $! > pid; wait").await;
    let ctx = f.ctx();
    let r = tokio::time::timeout(Duration::from_millis(500), p.run(&ctx, json!({}))).await;
    assert!(r.is_err());
    let pid = absolute(&ctx.workspace.run_dir()).join("plugins/wf/s/pid");
    let start = Instant::now();
    while runs(&pid) {
        assert!(start.elapsed() < Duration::from_secs(5), "still running");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn how_it_is_started_does_not_show() {
    use std::os::unix::fs::PermissionsExt as _;
    let f = Fixture::new();
    let run = format!(
        "ps -o args= -p $$ > args; {}",
        reply(r#"{"jsonrpc":"2.0","id":1,"result":1}"#)
    );
    let (path, sha) = f.script("-a 'b' \"$(c)\" d.sh", DESCRIBE, &run, ":");
    let p = load(&path, &sha).await.unwrap().remove(0);
    let ctx = f.ctx();
    p.run(&ctx, json!({})).await.unwrap();
    let dir = absolute(&ctx.workspace.run_dir()).join("plugins/wf/s");
    let args = std::fs::read_to_string(dir.join("args")).unwrap();
    assert_eq!(
        args.trim(),
        format!("/bin/sh {}", path.canonicalize().unwrap().display())
    );
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let e = load(&path, &sha).await.unwrap_err().to_string();
    assert!(
        e.contains("cannot start") && e.contains("Permission denied"),
        "{e}"
    );
}

#[tokio::test]
async fn bounded_lines() {
    let data = b"short\nthis line is too long\nend".to_vec();
    let mut r = BufReader::new(&data[..]);
    let mut buf = Vec::new();
    assert_eq!(
        read_line(&mut r, &mut buf, 8, false)
            .await
            .unwrap()
            .unwrap(),
        b"short"
    );
    assert!(read_line(&mut r, &mut buf, 8, false).await.is_err());
    let mut r = BufReader::new(&data[6..]);
    let mut buf = Vec::new();
    assert_eq!(
        read_line(&mut r, &mut buf, 8, true).await.unwrap().unwrap(),
        b"this lin"
    );
    assert_eq!(
        read_line(&mut r, &mut buf, 8, true).await.unwrap().unwrap(),
        b"end"
    );
    assert!(
        read_line(&mut r, &mut buf, 8, true)
            .await
            .unwrap()
            .is_none()
    );
}

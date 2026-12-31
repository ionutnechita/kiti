// SPDX-License-Identifier: Apache-2.0
//! SIGINT, SIGTERM and SIGHUP leave no temporary files behind and do not
//! hurt the commands of a run.

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kiti_pki::{CaOptions, LeafOptions, Pki, Usage};

const SIGNALS: [(&str, i32); 3] = [("INT", 2), ("TERM", 15), ("HUP", 1)];

/// A TLS registry with one file artifact, whose content never fully comes.
/// Returns its `host:port`; the CA is in `dir`.
fn stuck_registry(dir: &Path) -> String {
    let pki = Pki::open(dir);
    let ca = pki.ensure_ca(&CaOptions::default()).unwrap();
    let opts = LeafOptions::new("registry", Usage::ServerAuth).ip("127.0.0.1".parse().unwrap());
    let leaf = pki.ensure_leaf(&ca, "registry", &opts).unwrap();
    let tls = Arc::new(kiti_pki::server_config(&leaf, &ca, false).unwrap());
    std::fs::write(dir.join("ca.pem"), ca.cert_pem()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for tcp in listener.incoming().flatten() {
            let session = rustls::ServerConnection::new(Arc::clone(&tls)).unwrap();
            std::thread::spawn(move || {
                let mut s = BufReader::new(rustls::StreamOwned::new(session, tcp));
                loop {
                    let mut request = String::new();
                    s.read_line(&mut request)?;
                    let mut line = String::from("-");
                    while !line.trim().is_empty() {
                        line.clear();
                        s.read_line(&mut line)?;
                    }
                    let digest = format!("sha256:{}", "a".repeat(64));
                    let out = s.get_mut();
                    if request.contains("/blobs/") {
                        write!(out, "HTTP/1.1 200 OK\r\ncontent-length: 1000\r\n\r\nsome")?;
                        out.flush()?;
                        std::thread::sleep(Duration::from_mins(5));
                    }
                    let body = format!(
                        r#"{{"schemaVersion":2,"config":{{"mediaType":"x","digest":"{digest}","size":2}},"layers":[{{"mediaType":"application/octet-stream","digest":"{digest}","size":1000}}]}}"#
                    );
                    write!(
                        out,
                        "HTTP/1.1 200 OK\r\ncontent-type: application/vnd.oci.image.manifest.v1+json\r\ncontent-length: {}\r\n\r\n{body}",
                        body.len()
                    )?;
                    out.flush()?;
                }
                #[allow(unreachable_code)]
                std::io::Result::Ok(())
            });
        }
    });
    host
}

fn names(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir).map_or_else(|_| Vec::new(), |d| d.map(|e| e.unwrap().path()).collect())
}

/// Start `kiti args` in `ws`, send it `signal` once `dir` has an entry;
/// the signal it ended by.
fn interrupt(ws: &Path, args: &[&str], dir: &Path, signal: &str) -> Option<i32> {
    let path = format!(
        "{}:{}",
        ws.join("bin").display(),
        std::env::var("PATH").unwrap()
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_kiti"))
        .args(args)
        .current_dir(ws)
        .env("PATH", path)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    for _ in 0..1000 {
        if !names(dir).is_empty() || child.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if names(dir).is_empty() {
        let _ = child.kill();
        let out = child.wait_with_output().unwrap();
        panic!("nothing staged: {}", String::from_utf8_lossy(&out.stderr));
    }
    kill(signal, &child.id().to_string());
    ended(child).signal()
}

/// A workspace whose external registry is at `host`.
fn workspace(ws: &Path, host: &str) {
    std::fs::write(
        ws.join("kit.yaml"),
        format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: x}}\nspec:\n  registry: {{backend: external, url: \"https://{host}\", caFile: ca.pem, password: {{value: hunter2}}}}\n  cluster: {{provider: kind}}\n"
        ),
    )
    .unwrap();
}

#[test]
fn an_interrupted_pull_leaves_no_partial_file() {
    let ws = tempfile::tempdir().unwrap();
    let host = stuck_registry(ws.path());
    workspace(ws.path(), &host);
    let out = ws.path().join("out");
    std::fs::create_dir(&out).unwrap();
    for (signal, number) in SIGNALS {
        let args = ["artifact", "pull", "big:1", "--to", "out/big"];
        assert_eq!(interrupt(ws.path(), &args, &out, signal), Some(number));
        assert_eq!(names(&out), [] as [PathBuf; 0], "SIG{signal}");
    }
}

#[test]
fn an_interrupted_image_import_leaves_no_unpacked_archive() {
    let ws = tempfile::tempdir().unwrap();
    let host = stuck_registry(ws.path());
    workspace(ws.path(), &host);
    let blobs = ws.path().join("layout/blobs/sha256");
    std::fs::create_dir_all(&blobs).unwrap();
    for i in 0..20000 {
        std::fs::write(blobs.join(i.to_string()), "x").unwrap();
    }
    let tar = Command::new("tar")
        .args(["-cf", "a.tar", "-C", "layout", "."])
        .current_dir(ws.path())
        .status()
        .unwrap();
    assert!(tar.success());
    let tmp = ws.path().join(".kiti/tmp");
    for (signal, number) in SIGNALS {
        let args = ["image", "import", "a.tar"];
        assert_eq!(interrupt(ws.path(), &args, &tmp, signal), Some(number));
        assert_eq!(names(&tmp), [] as [PathBuf; 0], "SIG{signal}");
    }
}

#[test]
fn an_interrupted_exec_run_leaves_no_staged_file() {
    let ws = tempfile::tempdir().unwrap();
    let host = stuck_registry(ws.path());
    workspace(ws.path(), &host);
    let write = |name: &str, text: String| {
        let p = ws.path().join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    };
    let sudo = write("bin/sudo", "#!/bin/sh\nshift 2\nexec \"$@\"\n".to_owned());
    std::fs::set_permissions(&sudo, std::fs::Permissions::from_mode(0o755)).unwrap();
    write(
        ".kiti/run/day0.json",
        format!(
            r#"{{"kit":"x","workspaceId":"1","hostAddress":"127.0.0.1","caSpkiSha256":"","registry":"{host}","registryUsername":"admin"}}"#
        ),
    );
    let fifo = ws.path().join("fifo");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    write(
        "push.yaml",
        format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Executor\nmetadata: {{name: p}}\nspec:\n  steps:\n    - name: p\n      targets: {{day0: true}}\n      commands: [{{type: pushFile, src: \"{}\", artifact: \"a:1\", sudo: true}}]\n",
            fifo.display()
        ),
    );
    let cache = ws.path().join(".kiti/cache");
    for (signal, number) in SIGNALS {
        assert_eq!(
            interrupt(ws.path(), &["exec", "run", "push.yaml"], &cache, signal),
            Some(number)
        );
        assert_eq!(names(&cache), [] as [PathBuf; 0], "SIG{signal}");
        release(&fifo);
    }
    // Nor does one that ends by itself, here with an error.
    std::fs::remove_file(&fifo).unwrap();
    let path = format!("{}:/usr/bin:/bin", ws.path().join("bin").display());
    let out = Command::new(env!("CARGO_BIN_EXE_kiti"))
        .args(["exec", "run", "push.yaml"])
        .current_dir(ws.path())
        .env("PATH", path)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("`cat -- "), "{text}");
    assert_eq!(names(&cache), [] as [PathBuf; 0]);
}

/// End what waits to read `fifo`.
fn release(fifo: &Path) {
    let _ = std::fs::File::options().read(true).write(true).open(fifo);
}

fn wait_for(what: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if what() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

/// How `child` ended; it is killed when it does not end in time.
fn ended(mut child: Child) -> ExitStatus {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        if let Some(s) = child.try_wait().unwrap() {
            return s;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    panic!("did not end");
}

fn kill(signal: &str, pid: &str) {
    let sent = Command::new("kill")
        .args(["-s", signal, "--", pid])
        .status()
        .unwrap();
    assert!(sent.success());
}

/// A workspace with an executor spec that runs `commands` on the Day-0 host.
fn exec_workspace(ws: &Path, commands: &str) {
    let kit = "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: x}\nspec:\n  cluster: {provider: kind}\n";
    std::fs::write(ws.join("kit.yaml"), kit).unwrap();
    let spec = format!(
        "apiVersion: kiti.dev/v1alpha1\nkind: Executor\nmetadata: {{name: p}}\nspec:\n  steps:\n    - name: p\n      targets: {{day0: true}}\n      commands:\n{commands}"
    );
    std::fs::write(ws.join("run.yaml"), spec).unwrap();
}

/// `kiti exec run` in `ws`, in a process group of its own, once its first
/// command made the file `ready`.
fn running(ws: &Path, mut cmd: Command) -> Child {
    let child = cmd
        .args(["exec", "run", "run.yaml"])
        .current_dir(ws)
        .process_group(0)
        .spawn()
        .unwrap();
    assert!(wait_for(|| ws.join("ready").exists()));
    child
}

#[test]
fn commands_end_as_they_want_after_a_signal() {
    // Ctrl-C reaches the script too, a SIGTERM only kiti.
    for (signal, group, number) in [("INT", true, 2), ("TERM", false, 15)] {
        let ws = tempfile::tempdir().unwrap();
        exec_workspace(
            ws.path(),
            r#"        - type: script
          script: |
            cd "{{ workspace }}"
            trap 'sleep 1; touch cleaned; exit 1' INT
            touch ready
            for i in 1 2 3 4 5 6 7 8 9 10; do sleep 0.1; done
            touch finished
"#,
        );
        let child = running(ws.path(), Command::new(env!("CARGO_BIN_EXE_kiti")));
        let pid = child.id().to_string();
        kill(signal, &if group { format!("-{pid}") } else { pid });
        assert_eq!(ended(child).signal(), Some(number));
        let end = ws.path().join(if group { "cleaned" } else { "finished" });
        assert!(wait_for(|| end.exists()), "SIG{signal}: killed");
    }
}

#[test]
fn a_blocked_read_does_not_hold_up_the_exit() {
    let ws = tempfile::tempdir().unwrap();
    let fifo = ws.path().join("fifo");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    exec_workspace(
        ws.path(),
        r#"        - {type: run, argv: [touch, "{{ workspace }}/ready"]}
        - {type: put, src: fifo, dst: "{{ workspace }}/out"}
"#,
    );
    let child = running(ws.path(), Command::new(env!("CARGO_BIN_EXE_kiti")));
    std::thread::sleep(Duration::from_millis(300));
    kill("INT", &child.id().to_string());
    assert_eq!(ended(child).signal(), Some(2));
}

#[test]
fn a_signal_ignored_at_the_start_stays_ignored() {
    let ws = tempfile::tempdir().unwrap();
    exec_workspace(
        ws.path(),
        r#"        - {type: run, argv: [touch, "{{ workspace }}/ready"]}
        - {type: run, argv: [sleep, "1"]}
"#,
    );
    let mut nohup = Command::new("sh");
    nohup.args(["-c", "trap '' HUP; exec \"$0\" \"$@\""]);
    nohup.arg(env!("CARGO_BIN_EXE_kiti"));
    let child = running(ws.path(), nohup);
    kill("HUP", &child.id().to_string());
    assert_eq!(ended(child).code(), Some(0));
}

const SLOW: &str = r#"        - {type: run, argv: [touch, "{{ workspace }}/ready"]}
        - {type: run, argv: [sleep, "3"]}
"#;

#[test]
fn ctrl_c_stops_a_script_that_calls_kiti() {
    let ws = tempfile::tempdir().unwrap();
    exec_workspace(ws.path(), SLOW);
    let mut script = Command::new("bash");
    script.args([
        "-c",
        "for i in 1 2; do \"$0\" \"$@\"; echo >> next; done; exit 0",
    ]);
    script.arg(env!("CARGO_BIN_EXE_kiti"));
    let child = running(ws.path(), script);
    kill("INT", &format!("-{}", child.id()));
    assert_eq!(ended(child).signal(), Some(2));
    assert!(!ws.path().join("next").exists());
}

#[test]
fn a_reader_that_stopped_does_not_hold_up_the_exit() {
    let ws = tempfile::tempdir().unwrap();
    exec_workspace(ws.path(), SLOW);
    // More than the largest pipe (1 MiB): some `head`s enlarge it.
    let mut full = Command::new("sh");
    full.args([
        "-c",
        "(until [ -e ready ]; do sleep 0.05; done; head -c 8000000 /dev/zero >&2; touch drained) & \
         exec \"$0\" \"$@\"",
    ]);
    full.arg(env!("CARGO_BIN_EXE_kiti")).stderr(Stdio::piped());
    let child = running(ws.path(), full);
    std::thread::sleep(Duration::from_millis(500));
    assert!(!ws.path().join("drained").exists(), "the pipe is not full");
    kill("INT", &child.id().to_string());
    assert_eq!(ended(child).signal(), Some(2));
}

/// A workflow `w.yaml` with an external plugin that runs `run` for its
/// request and `cancel` when cancelled.
fn plugin_workspace(ws: &Path, run: &str, cancel: &str) {
    let plugin = ws.join("plugin.sh");
    let script = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"describe"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocol":1,"plugins":[{"name":"t.x"}]}}' ;;
    *'"validate"'*) echo '{"jsonrpc":"2.0","id":1,"result":null}' ;;
    *'"run"'*) touch "$HOME/ready"; RUN ;;
    *'"cancel"'*) CANCEL; echo '{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"stopped"}}' ;;
  esac
done
"#;
    std::fs::write(
        &plugin,
        script.replace("RUN", run).replace("CANCEL", cancel),
    )
    .unwrap();
    std::fs::set_permissions(&plugin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let sum = Command::new("sha256sum").arg(&plugin).output().unwrap();
    let sum = String::from_utf8(sum.stdout).unwrap();
    let sum = sum.split_whitespace().next().unwrap();
    let workflow = format!(
        "apiVersion: kiti.dev/v1alpha1\nkind: Workflow\nmetadata: {{name: w}}\nspec:\n  plugins: [{{path: plugin.sh, sha256: {sum}}}]\n  steps: [{{id: p, uses: t.x}}]\n"
    );
    std::fs::write(ws.join("w.yaml"), workflow).unwrap();
}

#[test]
fn ctrl_c_lets_an_external_plugin_clean_up() {
    let ws = tempfile::tempdir().unwrap();
    plugin_workspace(ws.path(), ":", "sleep 1; touch \"$HOME/cleaned\"");
    let child = Command::new(env!("CARGO_BIN_EXE_kiti"))
        .args(["workflow", "run", "w.yaml"])
        .current_dir(ws.path())
        .env("HOME", ws.path())
        .process_group(0)
        .spawn()
        .unwrap();
    assert!(wait_for(|| ws.path().join("ready").exists()));
    kill("INT", &format!("-{}", child.id()));
    assert_eq!(ended(child).code(), Some(1));
    assert!(ws.path().join("cleaned").exists(), "it was not cancelled");
}

#[test]
fn an_external_plugin_can_ask_in_the_terminal() {
    // `script` gives kiti a terminal.
    let ws = tempfile::tempdir().unwrap();
    let ask = r#"echo question > /dev/tty; read -r a < /dev/tty; echo "$a" > "$HOME/answer"; echo '{"jsonrpc":"2.0","id":1,"result":null}'"#;
    plugin_workspace(ws.path(), ask, ":");
    let command = format!("'{}' workflow run w.yaml", env!("CARGO_BIN_EXE_kiti"));
    let mut child = Command::new("script")
        .args(["-qec", &command, "/dev/null"])
        .current_dir(ws.path())
        .env("HOME", ws.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut keyboard = child.stdin.take().unwrap();
    assert!(wait_for(|| ws.path().join("ready").exists()));
    keyboard.write_all(b"yes\n").unwrap();
    assert_eq!(ended(child).code(), Some(0));
    let answer = std::fs::read_to_string(ws.path().join("answer")).unwrap();
    assert_eq!(answer.trim(), "yes");
}

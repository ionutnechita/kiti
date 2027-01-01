// SPDX-License-Identifier: Apache-2.0
use std::path::Path;
use std::process::Stdio;

use async_trait::async_trait;
use tokio::io::AsyncWriteExt;

use crate::end::{EndOnDrop, TIMEOUT_GRACE, Tree};
use crate::{Cmd, ExecError, Output, Transport, create_private, valid_env_name};

/// The local host (`day0`).
#[derive(Debug, Clone)]
pub struct Local {
    name: String,
}

impl Default for Local {
    fn default() -> Self {
        Self {
            name: "day0".into(),
        }
    }
}

impl Local {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }

    fn io(&self, context: String, source: std::io::Error) -> ExecError {
        ExecError::Io {
            target: self.name.clone(),
            context,
            source,
        }
    }
}

/// Writes the `$3` bytes on stdin to `$1` with octal mode `$2`, as root.
///
/// The file is completed in a new private directory next to the destination,
/// so that the final `mv` is atomic. The owner of the destination's directory
/// can rename or replace the private one, so nothing in it is reached through
/// its name: the script enters it, checks that it is its own (`stat` of `.`)
/// and uses relative names, which nobody else can change there. `mv` and
/// `rmdir` do not follow a symlink under the names they still have to use.
/// `-T` never puts a file *into* a directory found under the destination.
/// Short input (kiti was stopped) is not placed. The signal trap is for
/// shells that skip the `EXIT` trap when a signal ends them.
const PLACE: &str = r#"set -e
case $1 in /*) dst=$1 ;; *) dst=$PWD/$1 ;; esac
trap 'exit 1' HUP INT TERM
d=$(mktemp -d -- "$(dirname -- "$dst")/.kiti.XXXXXXXXXX")
trap 'rmdir -- "$d" || :' EXIT
cd -P -- "$d"
case $(stat -c %u:%a .) in "$(id -u):700" | "$(id -u):2700") ;; *) exit 1 ;; esac
f=kiti-${d##*.}
trap 'rm -f -- "$f"; cd /; rmdir -- "$d" || :' EXIT
install -T -m "$2" -- /dev/stdin "$f"
[ "$(wc -c < "$f")" -eq "$3" ]
mv -fT -- "$f" "$dst""#;

fn place(data: &[u8], dst: &Path, mode: u32) -> Cmd {
    let mode = format!("{:o}", mode & 0o7777);
    let dst = dst.to_string_lossy();
    let size = data.len().to_string();
    Cmd::new(["sh", "-c", PLACE, "sh", &*dst, &mode, &size]).stdin(data)
}

/// End `tree`, whose command `wait` waits for; the processes that still run.
/// Its output is read meanwhile, so that it can clean up.
async fn end<T>(
    mut tree: Tree,
    mut wait: std::pin::Pin<&mut impl Future<Output = T>>,
) -> Vec<String> {
    let mut ending =
        tokio::task::spawn_blocking(move || tree.terminate().then(|| tree.finish(TIMEOUT_GRACE)));
    let mut finished = false;
    let running = loop {
        tokio::select! {
            _ = &mut wait, if !finished => finished = true,
            r = &mut ending => break r.ok().flatten(),
        }
    };
    match running {
        Some(running) => running,
        None if finished => Vec::new(),
        // The command ended, but its output is still open.
        None => vec!["a process it left in the background".into()],
    }
}

#[async_trait]
impl Transport for Local {
    fn target(&self) -> &str {
        &self.name
    }

    async fn exec(&self, cmd: &Cmd) -> Result<Output, ExecError> {
        let argv = cmd.effective_argv();
        let (program, rest) = argv.split_first().ok_or_else(|| ExecError::Empty {
            target: self.name.clone(),
        })?;
        // With sudo the variables are part of `argv`.
        let env: &[(String, String)] = if cmd.sudo { &[] } else { &cmd.env };
        if let Some((name, _)) = cmd.env.iter().find(|(k, _)| !valid_env_name(k)) {
            return Err(ExecError::EnvName {
                target: self.name.clone(),
                name: name.clone(),
            });
        }
        tracing::debug!(target_host = %self.name, argv = ?cmd.argv, sudo = cmd.sudo, "exec");

        let mut child = tokio::process::Command::new(program)
            .args(rest)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(if cmd.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Otherwise `EndOnDrop` does it.
            .kill_on_drop(!Tree::supported())
            .spawn()
            .map_err(|source| ExecError::Spawn {
                target: self.name.clone(),
                program: program.clone(),
                source,
            })?;
        let mut tree = EndOnDrop::new(child.id());

        if let Some(data) = &cmd.stdin {
            let mut stdin = child.stdin.take().expect("stdin is piped");
            let data = data.clone();
            // Write concurrently so a child that fills stdout first cannot deadlock us.
            tokio::spawn(async move {
                let _ = stdin.write_all(&data).await;
            });
        }

        let mut wait = std::pin::pin!(child.wait_with_output());
        let out = match cmd.timeout {
            Some(t) => {
                if let Ok(out) = tokio::time::timeout(t, &mut wait).await {
                    out
                } else {
                    let running = match tree.take() {
                        Some(tree) => end(tree, wait).await,
                        None => Vec::new(),
                    };
                    return Err(ExecError::Timeout {
                        target: self.name.clone(),
                        argv: cmd.display_argv(),
                        after: t,
                        running,
                    });
                }
            }
            None => wait.await,
        }
        .map_err(|e| self.io(format!("waiting for `{program}`"), e))?;
        tree.take();

        Ok(Output {
            code: out.status.code(),
            stdout: out.stdout,
            stderr: out.stderr,
        })
    }

    async fn put(&self, data: &[u8], dst: &Path, mode: u32, sudo: bool) -> Result<(), ExecError> {
        if !sudo {
            let (data, dst2) = (data.to_vec(), dst.to_owned());
            return tokio::task::spawn_blocking(move || {
                kiti_core::fs::write_atomic(&dst2, &data, mode)
            })
            .await
            .expect("write task panicked")
            .map_err(|e| self.io(format!("writing {}", dst.display()), e));
        }
        self.run(&place(data, dst, mode).sudo(true)).await.map(drop)
    }

    async fn get(&self, src: &Path, sudo: bool) -> Result<Vec<u8>, ExecError> {
        if sudo {
            let s = src.to_string_lossy().into_owned();
            return Ok(self
                .run(&Cmd::new(["cat", "--", s.as_str()]).sudo(true))
                .await?
                .stdout);
        }
        tokio::fs::read(src)
            .await
            .map_err(|e| self.io(format!("reading {}", src.display()), e))
    }

    async fn get_file(&self, src: &Path, dst: &Path, sudo: bool) -> Result<(), ExecError> {
        let io = |e| self.io(format!("writing {}", dst.display()), e);
        let mut file = tokio::fs::File::from_std(create_private(dst).map_err(io)?);
        let src = src.to_string_lossy();
        let cmd = Cmd::new(["cat", "--", &*src]).sudo(sudo);
        let argv = cmd.effective_argv();
        let mut child = tokio::process::Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|source| ExecError::Spawn {
                target: self.name.clone(),
                program: argv[0].clone(),
                source,
            })?;
        // Through a pipe: when this is dropped or kiti ends, so does `cat`,
        // even as root, where only `sudo` can be killed.
        let mut stdout = child.stdout.take().expect("stdout is piped");
        let copy = async move {
            tokio::io::copy(&mut stdout, &mut file).await?;
            file.flush().await
        };
        let (copied, out) = tokio::join!(copy, child.wait_with_output());
        copied.map_err(io)?;
        let out = out.map_err(|e| self.io(format!("waiting for `{}`", argv[0]), e))?;
        Output {
            code: out.status.code(),
            stdout: Vec::new(),
            stderr: out.stderr,
        }
        .check(&self.name, &cmd)
        .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn captures_output_and_exit_code() {
        let l = Local::default();
        let out = l
            .exec(&Cmd::new(["sh", "-c", "echo out; echo err >&2; exit 3"]))
            .await
            .unwrap();
        assert_eq!(out.code, Some(3));
        assert_eq!(out.stdout, b"out\n");
        assert_eq!(out.stderr, b"err\n");
        let err = l
            .run(&Cmd::new(["sh", "-c", "echo boom >&2; exit 1"]))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("boom"), "{err}");
    }

    #[tokio::test]
    async fn failure_messages_are_redacted() {
        let pw = secrecy::SecretString::from("kiti-exec-test-Pw-77".to_owned());
        kiti_core::redact::register(&pw);
        let err = Local::default()
            .run(&Cmd::new([
                "sh",
                "-c",
                "echo \"login kiti-exec-test-Pw-77 rejected, token: abcdef123\" >&2; exit 1",
                "kiti-exec-test-Pw-77",
            ]))
            .await
            .unwrap_err()
            .to_string();
        assert!(!err.contains("kiti-exec-test-Pw-77"), "{err}");
        assert!(!err.contains("abcdef123"), "{err}");
        assert!(err.contains("token: ***"), "{err}");
    }

    #[tokio::test]
    async fn stdin_and_env() {
        let l = Local::default();
        let out = l
            .run(
                &Cmd::new(["sh", "-c", "cat; printf %s \"$X\""])
                    .stdin("in-")
                    .env("X", "env"),
            )
            .await
            .unwrap();
        assert_eq!(out.stdout_str(), "in-env");
    }

    #[tokio::test]
    async fn timeout_kills() {
        let l = Local::default();
        let err = l
            .exec(&Cmd::new(["sleep", "5"]).timeout(Duration::from_millis(100)))
            .await
            .unwrap_err();
        assert!(matches!(err, ExecError::Timeout { .. }));
    }

    /// Whether the process whose number is in `file` runs.
    fn runs(file: &Path) -> bool {
        let pid = std::fs::read_to_string(file).unwrap();
        std::fs::read_to_string(format!("/proc/{}/stat", pid.trim()))
            .is_ok_and(|s| !s.contains(") Z "))
    }

    /// Run `script` in `dir` with a timeout; how it ended.
    async fn time_out(dir: &Path, script: &str) -> String {
        let script = format!("cd \"$0\"; {script}");
        let cmd = Cmd::new(["sh", "-c", &*script, &*dir.to_string_lossy()]);
        let err = Local::default()
            .exec(&cmd.timeout(Duration::from_millis(500)))
            .await
            .unwrap_err();
        assert!(matches!(err, ExecError::Timeout { .. }), "{err}");
        err.to_string()
    }

    #[tokio::test]
    async fn a_timeout_ends_what_the_command_started() {
        let d = tempfile::tempdir().unwrap();
        for ignore in ["", "trap '' TERM;"] {
            let script = format!("{ignore} (sleep 60 & echo $! > pid; wait); :");
            let err = time_out(d.path(), &script).await;
            assert!(!runs(&d.path().join("pid")), "`{ignore}` left it running");
            assert!(!err.contains("still running"), "{err}");
        }
    }

    #[tokio::test]
    async fn a_command_that_timed_out_can_clean_up() {
        let d = tempfile::tempdir().unwrap();
        let script = "trap 'echo stopping; sleep 0.3; touch cleaned; exit 1' TERM; sleep 60 & wait";
        time_out(d.path(), script).await;
        assert!(d.path().join("cleaned").exists());
    }

    #[tokio::test]
    async fn a_timeout_names_what_it_cannot_end() {
        let d = tempfile::tempdir().unwrap();
        let err = time_out(d.path(), "sleep 3 &").await;
        assert!(err.contains("still running: a process it left"), "{err}");
    }

    #[tokio::test]
    async fn a_dropped_command_ends_with_what_it_started() {
        let d = tempfile::tempdir().unwrap();
        let script = "cd \"$0\"; trap '' TERM; (sleep 60 & echo $! > pid; wait); :";
        let cmd = Cmd::new(["sh", "-c", script, &*d.path().to_string_lossy()]);
        let l = Local::default();
        let r = tokio::time::timeout(Duration::from_millis(500), l.exec(&cmd)).await;
        assert!(r.is_err());
        // Before a workflow would try the step again.
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert!(!runs(&d.path().join("pid")));
    }

    #[tokio::test]
    async fn spawn_error_is_reported() {
        let err = Local::default()
            .exec(&Cmd::new(["/nonexistent/x"]))
            .await
            .unwrap_err();
        assert!(matches!(err, ExecError::Spawn { .. }));
        let err = Local::default().exec(&Cmd::default()).await.unwrap_err();
        assert!(matches!(err, ExecError::Empty { .. }));
    }

    #[tokio::test]
    async fn put_get_roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f");
        let l = Local::default();
        l.put(b"data", &p, 0o600, false).await.unwrap();
        assert_eq!(l.get(&p, false).await.unwrap(), b"data");
        let copy = d.path().join("copy");
        l.get_file(&p, &copy, false).await.unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), b"data");
        assert!(l.get_file(&p, &copy, false).await.is_err(), "it exists");
        let missing = d.path().join("missing");
        let err = l.get_file(&missing, &d.path().join("x"), false).await;
        assert!(matches!(err, Err(ExecError::Failed { .. })), "{err:?}");
    }

    /// The names in `dir`, sorted.
    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    #[tokio::test]
    async fn placing_as_root_ignores_what_others_prepared() {
        use std::os::unix::fs::PermissionsExt as _;
        let d = tempfile::tempdir().unwrap();
        let l = Local::default();
        let dst = d.path().join("f");
        // Another user guessed the temporary name.
        std::fs::create_dir(d.path().join("f.kiti-tmp")).unwrap();
        l.run(&place(b"data", &dst, 0o640)).await.unwrap();
        assert!(
            dst.is_file(),
            "the prepared directory took the file's place"
        );
        assert_eq!(std::fs::read(&dst).unwrap(), b"data");
        let mode = std::fs::metadata(&dst).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o640);
        l.run(&place(b"new", &dst, 0o600)).await.unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"new");
        assert_eq!(names(d.path()), ["f", "f.kiti-tmp"]);
    }

    /// Place a file while `tool` does `script` first: what the owner of the
    /// directory could do at that moment. `$HOME_DIR` is that directory.
    async fn place_during(d: &Path, tool: &str, script: &str) -> Result<(), ExecError> {
        use std::os::unix::fs::PermissionsExt as _;
        let (bin, home) = (d.join("bin"), d.join("home"));
        std::fs::create_dir(&bin).unwrap();
        std::fs::create_dir(&home).unwrap();
        let old = std::env::var("PATH").unwrap();
        let shim = bin.join(tool);
        std::fs::write(&shim, format!("#!/bin/sh\nPATH='{old}'\n{script}\n")).unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cmd = place(b"data", &home.join("f"), 0o644)
            .env("PATH", format!("{}:{old}", bin.display()))
            .env("HOME_DIR", home.to_string_lossy());
        Local::default().run(&cmd).await.map(drop)
    }

    #[tokio::test]
    async fn a_directory_swapped_in_is_not_used() {
        use std::os::unix::fs::PermissionsExt as _;
        let d = tempfile::tempdir().unwrap();
        // Right after `mktemp`, a symlink to a directory others can write.
        let script = r#"t=$(mktemp "$@"); rmdir "$t"; mkdir "$HOME_DIR/open"
            chmod 755 "$HOME_DIR/open"; ln -s open "$t"; echo "$t""#;
        assert!(place_during(d.path(), "mktemp", script).await.is_err());
        let home = d.path().join("home");
        assert!(!home.join("f").exists());
        assert!(names(&home.join("open")).is_empty());
        let mode = std::fs::metadata(home.join("open")).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o755);
    }

    #[tokio::test]
    async fn a_symlink_swapped_in_is_not_followed() {
        use std::os::unix::fs::PermissionsExt as _;
        let d = tempfile::tempdir().unwrap();
        let victim = d.path().join("victim");
        std::fs::write(&victim, "secret").unwrap();
        std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o600)).unwrap();
        // While `install` runs, the private directory is moved away and one
        // takes its name where every file leads to the victim.
        let script = r#"for f; do :; done
            t=$(echo "$HOME_DIR"/.kiti.*); mv "$t" "$HOME_DIR/away"; mkdir "$t"
            ln -s ../../victim "$t/$f"; install "$@""#;
        place_during(d.path(), "install", script).await.unwrap();
        let dst = d.path().join("home/f");
        assert_eq!(std::fs::read(&dst).unwrap(), b"data");
        assert!(!dst.is_symlink());
        assert_eq!(std::fs::read(&victim).unwrap(), b"secret");
        let mode = std::fs::metadata(&victim).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[tokio::test]
    async fn short_input_does_not_replace_the_file() {
        let d = tempfile::tempdir().unwrap();
        let dst = d.path().join("f");
        std::fs::write(&dst, "old").unwrap();
        let cut = place(b"new content", &dst, 0o600).stdin("new");
        assert!(Local::default().run(&cut).await.is_err());
        assert_eq!(std::fs::read(&dst).unwrap(), b"old");
        assert_eq!(names(d.path()), ["f"]);
    }

    #[test]
    fn a_stopped_placement_leaves_no_temporary_file() {
        use std::os::unix::fs::PermissionsExt as _;
        let d = tempfile::tempdir().unwrap();
        let cmd = place(b"new content", &d.path().join("f"), 0o644);
        let mut child = std::process::Command::new(&cmd.argv[0])
            .args(&cmd.argv[1..])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let inside = |dir: &Path| names(dir).first().map(|n| dir.join(n));
        let (tmp, file) = loop {
            let tmp = inside(d.path());
            if let Some((tmp, file)) = tmp.and_then(|t| inside(&t).map(|f| (t, f))) {
                break (tmp, file);
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let mode = |p| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(tmp), 0o700, "private until complete");
        assert_eq!(mode(file), 0o600, "private until complete");
        let killed = std::process::Command::new("kill")
            .arg(child.id().to_string())
            .status()
            .unwrap();
        assert!(killed.success());
        drop(child.stdin.take());
        assert!(!child.wait().unwrap().success());
        assert!(names(d.path()).is_empty(), "{:?}", names(d.path()));
    }

    #[tokio::test]
    async fn a_failed_placement_leaves_no_temporary_file() {
        let d = tempfile::tempdir().unwrap();
        let dst = d.path().join("dir");
        std::fs::create_dir(&dst).unwrap();
        let l = Local::default();
        assert!(l.run(&place(b"data", &dst, 0o600)).await.is_err());
        assert_eq!(names(d.path()), ["dir"]);
        assert!(names(&dst).is_empty(), "{:?}", names(&dst));
    }

    #[tokio::test]
    async fn env_reaches_a_command_run_with_sudo() {
        // `sudo` resets its own environment: the variables go after it.
        let c = Cmd::new(["tool", "x"])
            .env("A", "1 2")
            .env("B", "")
            .sudo(true);
        assert_eq!(
            c.effective_argv(),
            ["sudo", "-n", "--", "env", "A=1 2", "B=", "tool", "x"]
        );
        let c = Cmd::new(["tool"]).sudo(true);
        assert_eq!(c.effective_argv(), ["sudo", "-n", "--", "tool"]);
        // Without sudo they are set on the process, not shown in its arguments.
        let c = Cmd::new(["tool"]).env("A", "1");
        assert_eq!(c.effective_argv(), ["tool"]);
        // A name `env` would take for an option or for the command.
        for name in ["-S", "A B", "1X", ""] {
            for sudo in [false, true] {
                let c = Cmd::new(["true"]).env(name, "s3cr3t").sudo(sudo);
                let err = Local::default().exec(&c).await.unwrap_err();
                assert!(matches!(err, ExecError::EnvName { .. }), "{err}");
                assert!(!err.to_string().contains("s3cr3t"), "{err}");
            }
        }
    }

    #[test]
    fn debug_hides_env_values() {
        let c = Cmd::new(["x"]).env("TOKEN", "s3cr3t");
        assert!(!format!("{c:?}").contains("s3cr3t"));
    }
}

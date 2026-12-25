// SPDX-License-Identifier: Apache-2.0
use std::path::Path;
use std::process::Stdio;

use async_trait::async_trait;
use tokio::io::AsyncWriteExt;

use crate::{Cmd, ExecError, Output, Transport};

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
        tracing::debug!(target_host = %self.name, argv = ?cmd.argv, sudo = cmd.sudo, "exec");

        let mut child = tokio::process::Command::new(program)
            .args(rest)
            .envs(cmd.env.iter().map(|(k, v)| (k, v)))
            .stdin(if cmd.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|source| ExecError::Spawn {
                target: self.name.clone(),
                program: program.clone(),
                source,
            })?;

        if let Some(data) = &cmd.stdin {
            let mut stdin = child.stdin.take().expect("stdin is piped");
            let data = data.clone();
            // Write concurrently so a child that fills stdout first cannot deadlock us.
            tokio::spawn(async move {
                let _ = stdin.write_all(&data).await;
            });
        }

        let wait = child.wait_with_output();
        let out = match cmd.timeout {
            Some(t) => tokio::time::timeout(t, wait)
                .await
                .map_err(|_| ExecError::Timeout {
                    target: self.name.clone(),
                    argv: cmd.display_argv(),
                    after: t,
                })?,
            None => wait.await,
        }
        .map_err(|e| self.io(format!("waiting for `{program}`"), e))?;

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
        // As root: stream through `install`, which creates the file with the mode set.
        let dst_s = dst.to_string_lossy().into_owned();
        let tmp = format!("{dst_s}.kiti-tmp");
        let mode_s = format!("{mode:o}");
        self.run(
            &Cmd::new(["install", "-m", mode_s.as_str(), "/dev/stdin", tmp.as_str()])
                .sudo(true)
                .stdin(data),
        )
        .await?;
        self.run(&Cmd::new(["mv", "-f", "--", tmp.as_str(), dst_s.as_str()]).sudo(true))
            .await?;
        Ok(())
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
    }

    #[test]
    fn debug_hides_env_values() {
        let c = Cmd::new(["x"]).env("TOKEN", "s3cr3t");
        assert!(!format!("{c:?}").contains("s3cr3t"));
    }
}

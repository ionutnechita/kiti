// SPDX-License-Identifier: Apache-2.0
//! End-to-end tests against an in-process SSH server.
//!
//! The server runs `exec` requests with `sh -c` on this machine and serves
//! SFTP from the local filesystem, so remote paths are local temp paths.
//! A `sudo` shim on the server's `PATH` lets the root code paths run
//! without privileges.

use std::collections::HashMap;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use kiti_exec::{Cmd, ExecError, Transport};
use kiti_ssh::{Auth, HostKeyPolicy, SshConfig, SshError, SshTransport, ssh_error};
use russh::keys::ssh_key::LineEnding;
use russh::keys::{Algorithm, PrivateKey, PublicKey, PublicKeyBase64 as _};
use russh::server::{self, Auth as ServerAuth, ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId, ChannelMsg};
use russh_sftp::protocol::{
    Attrs, Data, FileAttributes, Handle as SftpHandleReply, OpenFlags, SftpHandle, SftpString,
    Status, StatusCode,
};
use secrecy::{ExposeSecret as _, SecretString};
use tokio::io::AsyncWriteExt as _;
use tokio::sync::Mutex;

const USER: &str = "kiti";
const PASSWORD: &str = "hunter2";

// ---------------------------------------------------------------- server

struct TestServer {
    addr: std::net::SocketAddr,
    host_key: PublicKey,
    sessions: Arc<Mutex<Vec<server::Handle>>>,
    /// `direct-tcpip` channels opened (jump host use).
    forwards: Arc<std::sync::atomic::AtomicUsize>,
    _shim: tempfile::TempDir,
}

impl TestServer {
    async fn start(client_key: PublicKey) -> Self {
        let host = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
        let host_key = host.public_key().clone();
        let mut cfg = server::Config::default();
        cfg.keys = vec![host];
        cfg.auth_rejection_time = Duration::from_millis(10);
        cfg.auth_rejection_time_initial = Some(Duration::ZERO);
        let cfg = Arc::new(cfg);

        let shim = tempfile::tempdir().unwrap();
        let sudo = shim.path().join("sudo");
        std::fs::write(
            &sudo,
            "#!/bin/sh\n[ \"$1\" = -n ] && shift\n[ \"$1\" = -- ] && shift\n\
                               SUDO_SHIM=1 exec \"$@\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&sudo, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let path = format!(
            "{}:{}",
            shim.path().display(),
            std::env::var("PATH").unwrap()
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let sessions: Arc<Mutex<Vec<server::Handle>>> = Arc::default();
        let sessions2 = Arc::clone(&sessions);
        let forwards: Arc<std::sync::atomic::AtomicUsize> = Arc::default();
        let forwards2 = Arc::clone(&forwards);
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                let h = Handler {
                    client_key: client_key.clone(),
                    channels: HashMap::new(),
                    path: path.clone(),
                    forwards: Arc::clone(&forwards2),
                };
                let cfg = Arc::clone(&cfg);
                let sessions = Arc::clone(&sessions2);
                tokio::spawn(async move {
                    if let Ok(running) = server::run_stream(cfg, tcp, h).await {
                        sessions.lock().await.push(running.handle());
                        let _ = running.await;
                    }
                });
            }
        });
        Self {
            addr,
            host_key,
            sessions,
            forwards,
            _shim: shim,
        }
    }

    fn pin(&self) -> HostKeyPolicy {
        HostKeyPolicy::Pinned(self.host_key.to_openssh().unwrap())
    }

    async fn drop_connections(&self) {
        for h in self.sessions.lock().await.drain(..) {
            let _ = h
                .disconnect(russh::Disconnect::ByApplication, "bye".into(), "en".into())
                .await;
        }
    }
}

struct Handler {
    client_key: PublicKey,
    channels: HashMap<ChannelId, Channel<Msg>>,
    path: String,
    forwards: Arc<std::sync::atomic::AtomicUsize>,
}

impl server::Handler for Handler {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, pw: &str) -> Result<ServerAuth, Self::Error> {
        Ok(if user == USER && pw == PASSWORD {
            ServerAuth::Accept
        } else {
            ServerAuth::reject()
        })
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: server::VerifiedPublicKey<'_>,
    ) -> Result<ServerAuth, Self::Error> {
        let ok =
            user == USER && key.public_key.public_key_bytes() == self.client_key.public_key_bytes();
        Ok(if ok {
            ServerAuth::Accept
        } else {
            ServerAuth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _originator: &str,
        _originator_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        let Ok(port) = u16::try_from(port) else {
            return Ok(());
        };
        let Ok(mut tcp) = tokio::net::TcpStream::connect((host, port)).await else {
            // Dropping `reply` rejects the channel.
            return Ok(());
        };
        self.forwards
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        reply.accept().await;
        tokio::spawn(async move {
            let mut stream = channel.into_stream();
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut tcp).await;
        });
        Ok(())
    }

    async fn exec_request(
        &mut self,
        id: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let Some(ch) = self.channels.remove(&id) else {
            return session.channel_failure(id);
        };
        session.channel_success(id)?;
        let line = String::from_utf8_lossy(data).into_owned();
        tokio::spawn(run_exec(ch, line, self.path.clone()));
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        match (name, self.channels.remove(&id)) {
            ("sftp", Some(ch)) => {
                session.channel_success(id)?;
                russh_sftp::server::run(ch.into_stream(), LocalSftp::default()).await;
                Ok(())
            }
            _ => session.channel_failure(id),
        }
    }
}

async fn run_exec(ch: Channel<Msg>, line: String, path: String) {
    use std::process::Stdio;
    // `exec` makes the result independent of the local `sh`: bash execs a
    // lone simple command itself, dash does not, and only the former lets a
    // signal-killed command surface as an SSH exit-signal.
    let mut child = tokio::process::Command::new("sh")
        .arg("-c")
        .arg(format!("exec {line}"))
        .env("PATH", path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (mut r, w) = ch.split();
    let mut stdin = child.stdin.take();
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let (mut ow, mut ew) = (w.make_writer(), w.make_writer_ext(Some(1)));
    let fo = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut out, &mut ow).await;
        let _ = ow.flush().await;
    });
    let fe = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut err, &mut ew).await;
        let _ = ew.flush().await;
    });
    loop {
        tokio::select! {
            msg = r.wait() => match msg {
                Some(ChannelMsg::Data { data }) => {
                    if let Some(s) = stdin.as_mut() {
                        let _ = s.write_all(&data).await;
                    }
                }
                Some(ChannelMsg::Eof) => stdin = None,
                Some(ChannelMsg::Close) | None => {
                    let _ = child.kill().await;
                    return;
                }
                Some(_) => {}
            },
            status = child.wait() => {
                let status = status.unwrap();
                let _ = fo.await;
                let _ = fe.await;
                if let Some(code) = status.code() {
                    let _ = w.exit_status(u32::try_from(code).unwrap()).await;
                }
                let _ = w.eof().await;
                let _ = w.close().await;
                return;
            }
        }
    }
}

/// SFTP backed by the local filesystem (absolute paths only).
#[derive(Default)]
struct LocalSftp {
    files: HashMap<Vec<u8>, std::fs::File>,
    next: u64,
}

fn ok_status(id: u32) -> Status {
    let (error_message, language_tag) = ("Ok".into(), "en".into());
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message,
        language_tag,
    }
}

fn io_code(e: &std::io::Error) -> StatusCode {
    match e.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

impl russh_sftp::server::Handler for LocalSftp {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn open(
        &mut self,
        id: u32,
        filename: SftpString,
        pflags: OpenFlags,
        _attrs: FileAttributes,
    ) -> Result<SftpHandleReply, Self::Error> {
        let path = PathBuf::from(filename.clone());
        let f = std::fs::OpenOptions::new()
            .read(pflags.contains(OpenFlags::READ))
            .write(pflags.contains(OpenFlags::WRITE))
            .append(pflags.contains(OpenFlags::APPEND))
            .create(pflags.contains(OpenFlags::CREATE))
            .truncate(pflags.contains(OpenFlags::TRUNCATE))
            .open(&path)
            .map_err(|e| io_code(&e))?;
        self.next += 1;
        let h = self.next.to_string().into_bytes();
        self.files.insert(h.clone(), f);
        Ok(SftpHandleReply {
            id,
            handle: h.into(),
        })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        self.files.remove(handle.as_bytes());
        Ok(ok_status(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let f = self
            .files
            .get_mut(handle.as_bytes())
            .ok_or(StatusCode::Failure)?;
        f.seek(SeekFrom::Start(offset)).map_err(|e| io_code(&e))?;
        let mut buf = vec![0; len as usize];
        let n = f.read(&mut buf).map_err(|e| io_code(&e))?;
        if n == 0 {
            return Err(StatusCode::Eof);
        }
        buf.truncate(n);
        Ok(Data { id, data: buf })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let f = self
            .files
            .get_mut(handle.as_bytes())
            .ok_or(StatusCode::Failure)?;
        f.seek(SeekFrom::Start(offset)).map_err(|e| io_code(&e))?;
        f.write_all(&data).map_err(|e| io_code(&e))?;
        Ok(ok_status(id))
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        let f = self
            .files
            .get(handle.as_bytes())
            .ok_or(StatusCode::Failure)?;
        let m = f.metadata().map_err(|e| io_code(&e))?;
        Ok(Attrs {
            id,
            attrs: FileAttributes::from(&m),
        })
    }
}

// ---------------------------------------------------------------- helpers

struct Fixture {
    server: TestServer,
    client_key: SecretString,
}

async fn fixture() -> Fixture {
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let server = TestServer::start(key.public_key().clone()).await;
    let pem = key.to_openssh(LineEnding::LF).unwrap();
    Fixture {
        server,
        client_key: SecretString::from(pem.as_str().to_owned()),
    }
}

impl Fixture {
    fn config(&self, policy: HostKeyPolicy) -> SshConfig {
        let auth = Auth::Key {
            private_key: self.client_key.clone(),
            passphrase: None,
        };
        SshConfig::new("node", "127.0.0.1", USER, auth, policy)
            .port(self.server.addr.port())
            .connect_timeout(Duration::from_secs(5))
    }

    async fn connect(&self) -> SshTransport {
        SshTransport::connect(self.config(self.server.pin()))
            .await
            .unwrap()
    }
}

fn ssh(e: &ExecError) -> &SshError {
    ssh_error(e).unwrap_or_else(|| panic!("not an SSH error: {e:?}"))
}

fn sh(script: &str) -> Cmd {
    Cmd::new(["sh", "-c", script])
}

// ---------------------------------------------------------------- tests

#[tokio::test]
async fn exec_output_exit_code_and_stdin() {
    let f = fixture().await;
    let t = f.connect().await;
    assert_eq!(t.target(), "node");

    let out = t.exec(&sh("echo out; echo err >&2; exit 7")).await.unwrap();
    assert_eq!((out.code, out.stdout_str().as_str()), (Some(7), "out\n"));
    assert_eq!(out.stderr, b"err\n");

    let out = t
        .run(&Cmd::new(["cat"]).stdin("piped\0bytes"))
        .await
        .unwrap();
    assert_eq!(out.stdout, b"piped\0bytes");
    // Without stdin the command sees EOF instead of hanging.
    assert_eq!(t.run(&Cmd::new(["cat"])).await.unwrap().stdout, b"");

    let err = t.run(&sh("echo boom >&2; exit 2")).await.unwrap_err();
    assert!(
        matches!(err, ExecError::Failed { code: Some(2), .. }),
        "{err}"
    );
    assert!(err.to_string().contains("boom"));

    let out = t.exec(&sh("kill -9 $$")).await.unwrap();
    assert_eq!(out.code, None);
}

#[tokio::test]
async fn quoting_survives_nasty_arguments() {
    let f = fixture().await;
    let t = f.connect().await;
    let nasty = [
        "$(id)",
        "`id`",
        "it's",
        "\"dq\"",
        "a b  c",
        "line1\nline2",
        "*",
        "",
        ";|&>",
    ];
    let mut argv = vec!["printf", "%s\\0"];
    argv.extend(nasty);
    let out = t.run(&Cmd::new(argv)).await.unwrap();
    let got: Vec<&[u8]> = out.stdout.split(|b| *b == 0).collect();
    let want: Vec<&[u8]> = nasty
        .map(str::as_bytes)
        .into_iter()
        .chain([&b""[..]])
        .collect();
    assert_eq!(got, want);
}

#[tokio::test]
async fn env_and_sudo_prefix() {
    let f = fixture().await;
    let t = f.connect().await;
    let out = t
        .run(
            &sh("printf '%s|%s' \"$A\" \"$SUDO_SHIM\"")
                .env("A", "x $(y) 'z'")
                .sudo(true),
        )
        .await
        .unwrap();
    assert_eq!(out.stdout_str(), "x $(y) 'z'|1");
    let err = t
        .exec(&Cmd::new(["true"]).env("NOT VALID", "1"))
        .await
        .unwrap_err();
    assert!(matches!(ssh(&err), SshError::EnvName { .. }));
    assert!(matches!(
        t.exec(&Cmd::default()).await,
        Err(ExecError::Empty { .. })
    ));
}

#[tokio::test]
async fn timeout_closes_channel_and_connection_stays_usable() {
    let f = fixture().await;
    let t = f.connect().await;
    let started = std::time::Instant::now();
    let err = t
        .exec(&Cmd::new(["sleep", "10"]).timeout(Duration::from_millis(200)))
        .await;
    assert!(matches!(err, Err(ExecError::Timeout { .. })), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(
        t.run(&Cmd::new(["echo", "ok"])).await.unwrap().stdout,
        b"ok\n"
    );
}

#[tokio::test]
async fn concurrent_commands_share_one_connection() {
    let f = fixture().await;
    let t = Arc::new(f.connect().await);
    let jobs: Vec<_> = (0..8)
        .map(|i| {
            let t = Arc::clone(&t);
            tokio::spawn(async move {
                t.run(&Cmd::new(["echo", &i.to_string()]))
                    .await
                    .unwrap()
                    .stdout_str()
            })
        })
        .collect();
    for (i, j) in jobs.into_iter().enumerate() {
        assert_eq!(j.await.unwrap(), format!("{i}\n"));
    }
    assert_eq!(f.server.sessions.lock().await.len(), 1);
}

#[tokio::test]
async fn reconnects_after_drop() {
    let f = fixture().await;
    let t = f.connect().await;
    t.run(&Cmd::new(["true"])).await.unwrap();
    f.server.drop_connections().await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        t.run(&Cmd::new(["echo", "back"])).await.unwrap().stdout,
        b"back\n"
    );
    assert_eq!(
        f.server.sessions.lock().await.len(),
        1,
        "a new session was opened"
    );
}

#[tokio::test]
async fn put_and_get_roundtrip() {
    let f = fixture().await;
    let t = f.connect().await;
    let d = tempfile::tempdir().unwrap();
    let dst = d.path().join("conf.yaml");
    let data: Vec<u8> = (0..200_000u32)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect();

    t.put(&data, &dst, 0o640, false).await.unwrap();
    assert_eq!(std::fs::read(&dst).unwrap(), data);
    assert_eq!(mode(&dst), 0o640);
    assert_eq!(t.get(&dst, false).await.unwrap(), data);

    // Overwrite atomically and leave no temp files behind.
    t.put(b"v2", &dst, 0o600, false).await.unwrap();
    assert_eq!(std::fs::read(&dst).unwrap(), b"v2");
    assert_eq!(mode(&dst), 0o600);
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);

    let err = t.get(&d.path().join("missing"), false).await.unwrap_err();
    assert!(matches!(ssh(&err), SshError::Sftp { .. }), "{err}");
    let err = t
        .put(b"x", &d.path().join("no/such/dir/f"), 0o600, false)
        .await
        .unwrap_err();
    assert!(matches!(err, ExecError::Failed { .. }), "{err}");
}

#[tokio::test]
async fn put_and_get_with_sudo() {
    let f = fixture().await;
    let t = f.connect().await;
    let d = tempfile::tempdir().unwrap();
    let dst = d.path().join("root-owned");
    t.put(b"secret", &dst, 0o600, true).await.unwrap();
    assert_eq!(std::fs::read(&dst).unwrap(), b"secret");
    assert_eq!(mode(&dst), 0o600);
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
    assert_eq!(t.get(&dst, true).await.unwrap(), b"secret");
}

#[tokio::test]
async fn get_file_streams_to_a_private_file() {
    let f = fixture().await;
    let t = f.connect().await;
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("a file");
    let data: Vec<u8> = (0..5_000_000u32).map(|i| i.to_le_bytes()[1]).collect();
    std::fs::write(&src, &data).unwrap();
    for sudo in [false, true] {
        let dst = d.path().join(format!("copy-{sudo}"));
        t.get_file(&src, &dst, sudo).await.unwrap();
        assert!(std::fs::read(&dst).unwrap() == data, "sudo {sudo}");
        assert_eq!(mode(&dst), 0o600);
        // An existing file is not written to.
        assert!(t.get_file(&src, &dst, sudo).await.is_err());
    }
    let err = t
        .get_file(&d.path().join("missing"), &d.path().join("x"), false)
        .await
        .unwrap_err();
    assert!(matches!(err, ExecError::Failed { .. }), "{err}");
}

#[tokio::test]
async fn put_does_not_write_into_a_directory_at_the_destination() {
    let f = fixture().await;
    let t = f.connect().await;
    let d = tempfile::tempdir().unwrap();
    let dst = d.path().join("dir");
    std::fs::create_dir(&dst).unwrap();
    for sudo in [false, true] {
        assert!(t.put(b"x", &dst, 0o600, sudo).await.is_err(), "sudo {sudo}");
        assert_eq!(std::fs::read_dir(&dst).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
    }
}

fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o7777
}

#[tokio::test]
async fn wrong_pinned_host_key_is_rejected() {
    let f = fixture().await;
    let other = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let pin = HostKeyPolicy::Pinned(other.public_key().to_openssh().unwrap());
    let err = SshTransport::connect(f.config(pin)).await.unwrap_err();
    let e = ssh(&err);
    assert!(matches!(e, SshError::HostKeyMismatch { .. }), "{e}");
    assert!(e.to_string().contains(&kiti_ssh::fingerprint_sha256(
        &f.server.host_key.public_key_bytes()
    )));
    assert_eq!(err.to_string(), "[node] host key verification failed");
}

#[tokio::test]
async fn jump_host_tunnels_and_verifies_both_keys() {
    let f = fixture().await;
    let bastion = TestServer::start(
        PrivateKey::from_openssh(f.client_key.expose_secret())
            .unwrap()
            .public_key()
            .clone(),
    )
    .await;
    let jump = f
        .config(bastion.pin())
        .port(bastion.addr.port())
        .connect_timeout(Duration::from_secs(5));
    let t = SshTransport::connect(f.config(f.server.pin()).jump(jump.clone()))
        .await
        .unwrap();
    let out = t.run(&sh("echo via-jump")).await.unwrap();
    assert_eq!(out.stdout_str(), "via-jump\n");
    assert_eq!(
        bastion.forwards.load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    // The jump host's key is checked on its own connection...
    let wrong = HostKeyPolicy::Pinned(f.server.host_key.to_openssh().unwrap());
    let bad_jump = SshConfig {
        host_key_policy: wrong,
        ..jump.clone()
    };
    let err = SshTransport::connect(f.config(f.server.pin()).jump(bad_jump))
        .await
        .unwrap_err();
    let e = ssh(&err);
    assert!(matches!(e, SshError::Jump { .. }), "{e}");
    assert!(matches!(e.innermost(), SshError::HostKeyMismatch { .. }));
    assert!(e.is_host_key_error());

    // ...and the target's key on the tunnelled one.
    let err = SshTransport::connect(f.config(bastion.pin()).jump(jump.clone()))
        .await
        .unwrap_err();
    assert!(matches!(ssh(&err), SshError::HostKeyMismatch { .. }));

    // A target the jump host cannot reach.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let err = SshTransport::connect(f.config(f.server.pin()).port(port).jump(jump.clone()))
        .await
        .unwrap_err();
    assert!(matches!(ssh(&err), SshError::Tunnel { .. }), "{err:?}");

    // One hop only.
    let chained = jump.clone().jump(jump.clone());
    let err = SshTransport::connect(f.config(f.server.pin()).jump(chained))
        .await
        .unwrap_err();
    assert!(matches!(ssh(&err), SshError::JumpChain { .. }));
}

#[tokio::test]
async fn known_hosts_unknown_then_accept_new() {
    let f = fixture().await;
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("known_hosts");

    let strict = HostKeyPolicy::KnownHosts { path: path.clone() };
    let err = SshTransport::connect(f.config(strict.clone()))
        .await
        .unwrap_err();
    assert!(
        matches!(ssh(&err), SshError::HostKeyUnknown { .. }),
        "{err:?}"
    );

    let tofu = HostKeyPolicy::AcceptNew { path: path.clone() };
    SshTransport::connect(f.config(tofu)).await.unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with(&format!(
        "[127.0.0.1]:{} ssh-ed25519 ",
        f.server.addr.port()
    )));

    let t = SshTransport::connect(f.config(strict)).await.unwrap();
    t.run(&Cmd::new(["true"])).await.unwrap();

    // A different server on the same address is now a mismatch.
    std::fs::write(&path, text.replace("AAAA", "AAAB")).unwrap();
    let err = SshTransport::connect(f.config(HostKeyPolicy::AcceptNew { path })).await;
    assert!(matches!(
        ssh(&err.unwrap_err()),
        SshError::HostKeyMismatch { .. }
    ));
}

#[tokio::test]
async fn password_auth_and_rejection() {
    let f = fixture().await;
    let mut cfg = f.config(f.server.pin());
    cfg.auth = Auth::Password(SecretString::from(PASSWORD));
    SshTransport::connect(cfg.clone())
        .await
        .unwrap()
        .run(&Cmd::new(["true"]))
        .await
        .unwrap();

    cfg.auth = Auth::Password(SecretString::from("wrong"));
    let err = SshTransport::connect(cfg.clone()).await.unwrap_err();
    assert!(
        matches!(
            ssh(&err),
            SshError::Auth {
                method: "password",
                ..
            }
        ),
        "{err:?}"
    );

    let stranger = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let pem = stranger.to_openssh(LineEnding::LF).unwrap();
    cfg.auth = Auth::Key {
        private_key: SecretString::from(pem.as_str()),
        passphrase: None,
    };
    let err = SshTransport::connect(cfg.clone()).await.unwrap_err();
    assert!(matches!(ssh(&err), SshError::Auth { .. }), "{err:?}");

    cfg.auth = Auth::Key {
        private_key: SecretString::from("not a key"),
        passphrase: None,
    };
    let err = SshTransport::connect(cfg).await.unwrap_err();
    assert!(matches!(ssh(&err), SshError::Key { .. }), "{err:?}");
}

#[tokio::test]
async fn connect_errors() {
    // Nothing listens on this port.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    drop(l);
    let cfg = SshConfig::new(
        "x",
        "127.0.0.1",
        USER,
        Auth::Agent,
        HostKeyPolicy::Pinned("x".into()),
    )
    .port(port);
    let err = SshTransport::connect(cfg).await.unwrap_err();
    assert!(matches!(ssh(&err), SshError::Connect { .. }), "{err:?}");

    // A listener that never speaks SSH.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cfg = SshConfig::new(
        "x",
        "127.0.0.1",
        USER,
        Auth::Agent,
        HostKeyPolicy::Pinned("x".into()),
    )
    .port(silent.local_addr().unwrap().port())
    .connect_timeout(Duration::from_millis(200));
    let err = SshTransport::connect(cfg).await.unwrap_err();
    assert!(
        matches!(ssh(&err), SshError::ConnectTimeout { .. }),
        "{err:?}"
    );
}

#[test]
fn debug_hides_secrets() {
    let cfg = SshConfig::new(
        "n",
        "h",
        "u",
        Auth::Password(SecretString::from("p4ssw0rd")),
        HostKeyPolicy::Pinned("k".into()),
    );
    assert!(!format!("{cfg:?}").contains("p4ssw0rd"));
}

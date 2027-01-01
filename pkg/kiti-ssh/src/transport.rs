// SPDX-License-Identifier: Apache-2.0
//! [`SshTransport`]: one multiplexed SSH connection per node.

use std::fmt;
use std::ops::Deref;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use kiti_exec::{Cmd, ExecError, Output, Transport, shell_join, valid_env_name};
use russh::client::{self, Handle, Msg};
use russh::keys::agent::client::AgentClient;
use russh::keys::{Algorithm, HashAlg, PrivateKeyWithHashAlg, PublicKeyBase64 as _};
use russh::keys::{PublicKeyOrCertificate, decode_secret_key};
use russh::{ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Preferred, Sig};
use russh_sftp::client::SftpSession;
use secrecy::ExposeSecret;
use tokio::io::AsyncWriteExt as _;
use tokio::sync::Mutex;

use crate::config::{Auth, SshConfig};
use crate::error::SshError;
use crate::hostkey::{self, Presented};

/// Unanswered keepalives before the connection is considered dead.
const KEEPALIVE_MAX: usize = 3;

/// Places a file that was uploaded to a temporary path, as root:
/// `$1` = temp file (absolute), `$2` = destination, `$3` = octal mode. It is
/// completed in a private directory next to the destination, which keeps the
/// final `mv` atomic. As in `kiti_exec::Local`, the script enters that
/// directory, checks that it is its own and uses relative names: the owner of
/// the destination's directory can replace it, but not what is in it.
const SUDO_PLACE: &str = r#"set -e
case $2 in /*) dst=$2 ;; *) dst=$PWD/$2 ;; esac
trap 'exit 1' HUP INT TERM
d=$(mktemp -d -- "$(dirname -- "$dst")/.kiti.XXXXXXXXXX")
trap 'rmdir -- "$d" || :' EXIT
cd -P -- "$d"
case $(stat -c %u:%a .) in "$(id -u):700" | "$(id -u):2700") ;; *) exit 1 ;; esac
f=kiti-${d##*.}
trap 'rm -f -- "$f"; cd /; rmdir -- "$d" || :' EXIT
install -T -m "$3" -- "$1" "$f"
mv -fT -- "$f" "$dst"
rm -f -- "$1""#;

/// Same, unprivileged: the temporary file is already next to `$2`.
const USER_PLACE: &str = r#"set -e
chmod "$3" -- "$1"
mv -fT -- "$1" "$2""#;

/// Errors raised inside the russh client handler.
#[derive(Debug)]
enum HandlerError {
    Russh(russh::Error),
    HostKey(SshError),
}

impl From<russh::Error> for HandlerError {
    fn from(e: russh::Error) -> Self {
        Self::Russh(e)
    }
}

/// russh client callbacks: only host-key verification matters.
struct Client {
    cfg: Arc<SshConfig>,
}

impl client::Handler for Client {
    type Error = HandlerError;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let cfg = &self.cfg;
        match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => {
                let blob = key.public_key_bytes();
                let alg = key.algorithm();
                let presented = Presented {
                    key_type: alg.as_str(),
                    blob: &blob,
                };
                hostkey::verify(&cfg.host_key_policy, &cfg.host, cfg.port, presented)
                    .map(|()| true)
                    .map_err(HandlerError::HostKey)
            }
            PublicKeyOrCertificate::Certificate(_) => {
                let host = crate::known_hosts::host_label(&cfg.host, cfg.port);
                Err(HandlerError::HostKey(SshError::HostCertificate { host }))
            }
        }
    }
}

/// A live connection to the target, and to the jump host it is tunnelled
/// through (kept open as long as the target connection).
struct Conn {
    target: Handle<Client>,
    _jump: Option<Handle<Client>>,
}

impl Deref for Conn {
    type Target = Handle<Client>;

    fn deref(&self) -> &Handle<Client> {
        &self.target
    }
}

/// SSH implementation of [`Transport`]. One TCP connection carries every
/// command and transfer as separate channels; if the connection drops it
/// is re-established once, on the next operation. Commands are never
/// re-run automatically.
pub struct SshTransport {
    cfg: Arc<SshConfig>,
    client_cfg: Arc<client::Config>,
    conn: Mutex<Arc<Conn>>,
}

impl fmt::Debug for SshTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SshTransport")
            .field("name", &self.cfg.name)
            .field("host", &self.cfg.host)
            .field("port", &self.cfg.port)
            .field("user", &self.cfg.user)
            .finish_non_exhaustive()
    }
}

/// russh defaults without legacy algorithms, preferring host-key types we
/// already trust for this host (so a host known by its ECDSA key is not
/// asked for an `ssh-ed25519` one we would then reject).
fn preferred(known_types: &[String]) -> Preferred {
    let mut key: Vec<Algorithm> = Preferred::DEFAULT
        .key
        .iter()
        .filter(|a| !matches!(a, Algorithm::Rsa { hash: None }))
        .cloned()
        .collect();
    let known = |a: &Algorithm| {
        let rsa = matches!(a, Algorithm::Rsa { .. });
        known_types
            .iter()
            .any(|t| if rsa { t == "ssh-rsa" } else { t == a.as_str() })
    };
    key.sort_by_key(|a| !known(a));
    let cipher = Preferred::DEFAULT
        .cipher
        .iter()
        .filter(|c| {
            let n = c.as_ref();
            !n.contains("cbc") && n != "none" && n != "clear"
        })
        .copied()
        .collect::<Vec<_>>();
    let mac = Preferred::DEFAULT
        .mac
        .iter()
        .filter(|m| !m.as_ref().contains("sha1") && m.as_ref() != "none")
        .copied()
        .collect::<Vec<_>>();
    Preferred {
        key: key.into(),
        cipher: cipher.into(),
        mac: mac.into(),
        ..Preferred::DEFAULT
    }
}

fn addr(cfg: &SshConfig) -> String {
    if cfg.host.contains(':') && !cfg.host.starts_with('[') {
        format!("[{}]:{}", cfg.host, cfg.port)
    } else {
        format!("{}:{}", cfg.host, cfg.port)
    }
}

impl SshTransport {
    /// Connect, verify the host key and authenticate.
    pub async fn connect(cfg: SshConfig) -> Result<Self, ExecError> {
        let cfg = Arc::new(cfg);
        let client_cfg = client_config(&cfg);
        let handle = Self::dial(&cfg, &client_cfg)
            .await
            .map_err(|e| e.into_exec(&cfg.name))?;
        Ok(Self {
            cfg,
            client_cfg,
            conn: Mutex::new(Arc::new(handle)),
        })
    }

    /// Connect to the target, through its jump host when it has one; the
    /// deadline covers both connections.
    async fn dial(
        cfg: &Arc<SshConfig>,
        client_cfg: &Arc<client::Config>,
    ) -> Result<Conn, SshError> {
        let addr = addr(cfg);
        let after = cfg.connect_timeout;
        tokio::time::timeout(after, Self::dial_conn(cfg, client_cfg, &addr))
            .await
            .map_err(|_| SshError::ConnectTimeout {
                addr: addr.clone(),
                after,
            })?
    }

    async fn dial_conn(
        cfg: &Arc<SshConfig>,
        client_cfg: &Arc<client::Config>,
        addr: &str,
    ) -> Result<Conn, SshError> {
        let Some(jump) = &cfg.jump else {
            let tcp = tokio::net::TcpStream::connect((cfg.host.as_str(), cfg.port))
                .await
                .map_err(|source| SshError::Connect {
                    addr: addr.to_owned(),
                    source,
                })?;
            let _ = tcp.set_nodelay(true);
            tracing::debug!(target_host = %cfg.name, %addr, user = %cfg.user, "ssh connect");
            return Ok(Conn {
                target: Self::handshake(cfg, client_cfg, addr, tcp).await?,
                _jump: None,
            });
        };
        let jump_addr = self::addr(jump);
        let wrap = |source| SshError::Jump {
            jump: jump_addr.clone(),
            source: Box::new(source),
        };
        if jump.jump.is_some() {
            return Err(SshError::JumpChain { jump: jump_addr });
        }
        let jump_cfg = Arc::new(SshConfig {
            jump: None,
            ..(**jump).clone()
        });
        let bastion = Box::pin(Self::dial_conn(
            &jump_cfg,
            &client_config(&jump_cfg),
            &jump_addr,
        ))
        .await
        .map_err(wrap)?;
        tracing::debug!(target_host = %cfg.name, %addr, jump = %jump_addr, "ssh tunnel");
        let channel = bastion
            .channel_open_direct_tcpip(cfg.host.as_str(), u32::from(cfg.port), "127.0.0.1", 0)
            .await
            .map_err(|source| SshError::Tunnel {
                jump: jump_addr.clone(),
                target: addr.to_owned(),
                source,
            })?;
        let target = Self::handshake(cfg, client_cfg, addr, channel.into_stream()).await?;
        Ok(Conn {
            target,
            _jump: Some(bastion.target),
        })
    }

    /// SSH handshake, host-key verification and authentication over
    /// `stream`.
    async fn handshake<S>(
        cfg: &Arc<SshConfig>,
        client_cfg: &Arc<client::Config>,
        addr: &str,
        stream: S,
    ) -> Result<Handle<Client>, SshError>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let client = Client {
            cfg: Arc::clone(cfg),
        };
        let mut handle = client::connect_stream(Arc::clone(client_cfg), stream, client)
            .await
            .map_err(|e| match e {
                HandlerError::HostKey(e) => e,
                HandlerError::Russh(source) => SshError::Handshake {
                    addr: addr.to_owned(),
                    source,
                },
            })?;
        authenticate(&mut handle, cfg).await?;
        Ok(handle)
    }

    /// The live connection, re-established if it has dropped.
    async fn handle(&self) -> Result<Arc<Conn>, SshError> {
        let mut conn = self.conn.lock().await;
        if conn.is_closed() {
            tracing::info!(target_host = %self.cfg.name, "ssh reconnect");
            *conn = Arc::new(Self::dial(&self.cfg, &self.client_cfg).await?);
        }
        Ok(Arc::clone(&conn))
    }

    /// Open a session channel, reconnecting once if the connection is gone.
    async fn channel(&self) -> Result<russh::Channel<Msg>, SshError> {
        let h = self.handle().await?;
        match h.channel_open_session().await {
            Ok(c) => Ok(c),
            Err(first) if h.is_closed() => {
                tracing::debug!(target_host = %self.cfg.name, error = %first, "channel lost");
                let h = self.handle().await?;
                h.channel_open_session()
                    .await
                    .map_err(|source| session_err("opening a channel", source))
            }
            Err(source) => Err(session_err("opening a channel", source)),
        }
    }

    async fn sftp(&self) -> Result<SftpSession, SshError> {
        let ch = self.channel().await?;
        ch.request_subsystem(true, "sftp")
            .await
            .map_err(|source| session_err("starting the sftp subsystem", source))?;
        SftpSession::new(ch.into_stream())
            .await
            .map_err(|source| SshError::Sftp {
                context: "starting a session".into(),
                source,
            })
    }

    fn err(&self, e: SshError) -> ExecError {
        e.into_exec(&self.cfg.name)
    }
}

/// russh client settings for `cfg`.
fn client_config(cfg: &SshConfig) -> Arc<client::Config> {
    let mut cc = client::Config::default();
    cc.preferred = preferred(&hostkey::expected_key_types(
        &cfg.host_key_policy,
        &cfg.host,
        cfg.port,
    ));
    cc.keepalive_interval = cfg.keepalive;
    cc.keepalive_max = KEEPALIVE_MAX;
    cc.nodelay = true;
    Arc::new(cc)
}

fn session_err(context: &str, source: russh::Error) -> SshError {
    SshError::Session {
        context: context.to_owned(),
        source,
    }
}

async fn authenticate(h: &mut Handle<Client>, cfg: &SshConfig) -> Result<(), SshError> {
    let user = cfg.user.as_str();
    let (method, ok) = match &cfg.auth {
        Auth::Password(pw) => {
            let r = h
                .authenticate_password(user, pw.expose_secret())
                .await
                .map_err(|source| session_err("authenticating", source))?;
            ("password", r.success())
        }
        Auth::Key {
            private_key,
            passphrase,
        } => {
            let key = decode_secret_key(
                private_key.expose_secret(),
                passphrase.as_ref().map(ExposeSecret::expose_secret),
            )
            .map_err(|source| SshError::Key { source })?;
            let hash = if key.algorithm().is_rsa() {
                rsa_hash(h).await?
            } else {
                None
            };
            let r = h
                .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                .await
                .map_err(|source| session_err("authenticating", source))?;
            ("public key", r.success())
        }
        Auth::Agent => ("agent", authenticate_agent(h, user).await?),
    };
    if ok {
        Ok(())
    } else {
        Err(SshError::Auth {
            user: user.to_owned(),
            method,
        })
    }
}

/// RSA signature hash to use; never SHA-1.
async fn rsa_hash(h: &Handle<Client>) -> Result<Option<HashAlg>, SshError> {
    match h.best_supported_rsa_hash().await {
        Ok(Some(Some(alg))) => Ok(Some(alg)),
        Ok(Some(None)) => Err(SshError::RsaSha1Only),
        // No `server-sig-algs`: every current server accepts rsa-sha2-256.
        Ok(None) | Err(_) => Ok(Some(HashAlg::Sha256)),
    }
}

async fn authenticate_agent(h: &mut Handle<Client>, user: &str) -> Result<bool, SshError> {
    let agent_err = |e: &dyn fmt::Display| SshError::Agent {
        message: e.to_string(),
    };
    let mut agent = AgentClient::connect_env()
        .await
        .map_err(|e| agent_err(&e))?;
    if let Some(binding) = h.agent_session_binding().cloned()
        && let Err(e) = agent.bind_session(&binding, false).await
    {
        tracing::debug!(error = %e, "agent does not support session binding");
    }
    let ids = agent
        .request_identities()
        .await
        .map_err(|e| agent_err(&e))?;
    if ids.is_empty() {
        return Err(SshError::Agent {
            message: "the agent holds no identities".into(),
        });
    }
    let mut rsa: Option<Option<HashAlg>> = None;
    for id in ids {
        let russh::keys::agent::AgentIdentity::PublicKey { key, .. } = id else {
            continue;
        };
        let hash = if key.algorithm().is_rsa() {
            if rsa.is_none() {
                rsa = Some(rsa_hash(h).await.ok().flatten());
            }
            match rsa.flatten() {
                Some(alg) => Some(alg),
                None => continue,
            }
        } else {
            None
        };
        match h
            .authenticate_publickey_with(user, key, hash, &mut agent)
            .await
        {
            Ok(r) if r.success() => return Ok(true),
            Ok(_) => {}
            Err(e) => tracing::debug!(error = %e, "agent identity failed"),
        }
    }
    Ok(false)
}

/// Build the remote command line: `[sudo -n --] [env K=V …] argv…`.
fn command_line(cmd: &Cmd) -> Result<String, SshError> {
    let mut argv: Vec<String> = Vec::with_capacity(cmd.argv.len() + cmd.env.len() + 4);
    if cmd.sudo {
        argv.extend(["sudo", "-n", "--"].map(str::to_owned));
    }
    if !cmd.env.is_empty() {
        argv.push("env".into());
        for (k, v) in &cmd.env {
            if !valid_env_name(k) {
                return Err(SshError::EnvName { name: k.clone() });
            }
            argv.push(format!("{k}={v}"));
        }
    }
    argv.extend(cmd.argv.iter().cloned());
    Ok(shell_join(&argv))
}

/// Send stdin then EOF while collecting output until the channel closes.
async fn drive(r: &mut ChannelReadHalf, w: &ChannelWriteHalf<Msg>, stdin: Option<&[u8]>) -> Output {
    let write = async {
        if let Some(data) = stdin
            && !data.is_empty()
        {
            w.data(data).await?;
        }
        w.eof().await
    };
    tokio::pin!(write);
    let mut written = false;
    let (mut stdout, mut stderr, mut code) = (Vec::new(), Vec::new(), None);
    loop {
        tokio::select! {
            res = &mut write, if !written => {
                written = true;
                if let Err(e) = res {
                    // The command may have exited without reading stdin.
                    tracing::debug!(error = %e, "stdin not fully delivered");
                }
            }
            msg = r.wait() => match msg {
                Some(ChannelMsg::Data { data }) => stdout.extend_from_slice(&data),
                Some(ChannelMsg::ExtendedData { data, ext: 1 }) => {
                    stderr.extend_from_slice(&data);
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => {
                    code = Some(i32::try_from(exit_status).unwrap_or(i32::MAX));
                }
                Some(ChannelMsg::ExitSignal { .. }) => code = None,
                Some(ChannelMsg::Close) | None => break,
                Some(_) => {}
            }
        }
    }
    Output {
        code,
        stdout,
        stderr,
    }
}

#[async_trait]
impl Transport for SshTransport {
    fn target(&self) -> &str {
        &self.cfg.name
    }

    async fn exec(&self, cmd: &Cmd) -> Result<Output, ExecError> {
        if cmd.argv.is_empty() {
            return Err(ExecError::Empty {
                target: self.cfg.name.clone(),
            });
        }
        let line = command_line(cmd).map_err(|e| self.err(e))?;
        tracing::debug!(target_host = %self.cfg.name, argv = ?cmd.argv, sudo = cmd.sudo, "exec");
        let ch = self.channel().await.map_err(|e| self.err(e))?;
        ch.exec(true, line)
            .await
            .map_err(|source| self.err(session_err("starting a command", source)))?;
        let (mut r, w) = ch.split();
        let run = drive(&mut r, &w, cmd.stdin.as_deref());
        match cmd.timeout {
            Some(t) => {
                if let Ok(out) = tokio::time::timeout(t, run).await {
                    Ok(out)
                } else {
                    // Best effort: most servers ignore signals, closing
                    // the channel hangs up the remote process.
                    let _ = w.signal(Sig::KILL).await;
                    let _ = w.close().await;
                    Err(ExecError::Timeout {
                        target: self.cfg.name.clone(),
                        argv: cmd.display_argv(),
                        after: t,
                        running: Vec::new(),
                    })
                }
            }
            None => Ok(run.await),
        }
    }

    async fn put(&self, data: &[u8], dst: &Path, mode: u32, sudo: bool) -> Result<(), ExecError> {
        let dst_s = dst.to_string_lossy().into_owned();
        let dir = match dst.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_string_lossy().into_owned(),
            _ => ".".to_owned(),
        };
        // An unprivileged temp file next to the destination keeps `mv`
        // atomic; as root the upload lands in the user's /tmp first.
        let template = if sudo {
            "/tmp/.kiti-upload.XXXXXXXXXX".to_owned()
        } else {
            format!("{dir}/.kiti.XXXXXXXXXX")
        };
        let tmp = self
            .run(&Cmd::new(["mktemp", "--", template.as_str()]))
            .await?;
        let tmp = tmp.stdout_str().trim_end_matches('\n').to_owned();
        if tmp.is_empty() || tmp.contains('\n') {
            return Err(ExecError::Transport {
                target: self.cfg.name.clone(),
                message: format!("mktemp returned an unusable path `{tmp}`"),
                source: None,
            });
        }

        let upload = async {
            let sftp = self.sftp().await?;
            let r = sftp.write(tmp.as_str(), data).await;
            let _ = sftp.close().await;
            r.map_err(|source| SshError::Sftp {
                context: format!("writing {tmp}"),
                source,
            })
        };
        let mode_s = format!("{:o}", mode & 0o7777);
        let script = if sudo { SUDO_PLACE } else { USER_PLACE };
        let placed = match upload.await.map_err(|e| self.err(e)) {
            Ok(()) => {
                let argv = [
                    "sh",
                    "-c",
                    script,
                    "sh",
                    tmp.as_str(),
                    dst_s.as_str(),
                    &mode_s,
                ];
                self.run(&Cmd::new(argv).sudo(sudo)).await.map(drop)
            }
            Err(e) => Err(e),
        };
        if placed.is_err() {
            let _ = self.exec(&Cmd::new(["rm", "-f", "--", tmp.as_str()])).await;
        }
        placed
    }

    async fn get(&self, src: &Path, sudo: bool) -> Result<Vec<u8>, ExecError> {
        let src_s = src.to_string_lossy().into_owned();
        if sudo {
            return Ok(self
                .run(&Cmd::new(["cat", "--", src_s.as_str()]).sudo(true))
                .await?
                .stdout);
        }
        let read = async {
            let sftp = self.sftp().await?;
            let r = sftp.read(src_s.as_str()).await;
            let _ = sftp.close().await;
            r.map_err(|source| SshError::Sftp {
                context: format!("reading {src_s}"),
                source,
            })
        };
        read.await.map_err(|e| self.err(e))
    }

    async fn get_file(&self, src: &Path, dst: &Path, sudo: bool) -> Result<(), ExecError> {
        let io = |source| ExecError::Io {
            target: self.cfg.name.clone(),
            context: format!("writing {}", dst.display()),
            source,
        };
        let mut file = tokio::fs::File::from_std(kiti_exec::create_private(dst).map_err(io)?);
        let src = src.to_string_lossy();
        let cmd = Cmd::new(["cat", "--", &*src]).sudo(sudo);
        let line = command_line(&cmd).map_err(|e| self.err(e))?;
        let ch = self.channel().await.map_err(|e| self.err(e))?;
        ch.exec(true, line)
            .await
            .map_err(|source| self.err(session_err("starting a command", source)))?;
        let (mut r, w) = ch.split();
        let mut out = Output {
            code: None,
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
        while let Some(msg) = r.wait().await {
            match msg {
                ChannelMsg::Data { data } => {
                    if let Err(e) = file.write_all(&data).await {
                        let _ = w.close().await;
                        return Err(io(e));
                    }
                }
                ChannelMsg::ExtendedData { data, ext: 1 } => out.stderr.extend_from_slice(&data),
                ChannelMsg::ExitStatus { exit_status } => {
                    out.code = Some(i32::try_from(exit_status).unwrap_or(i32::MAX));
                }
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        file.flush().await.map_err(io)?;
        // Without an exit status (a lost connection) the copy may be short.
        out.check(&self.cfg.name, &cmd).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_quotes_env_and_sudo() {
        let c = Cmd::new(["echo", "a b", "$(x)"]).env("K", "v w").sudo(true);
        assert_eq!(
            command_line(&c).unwrap(),
            "sudo -n -- env 'K=v w' echo 'a b' '$(x)'"
        );
        let c = Cmd::new(["true"]).env("BAD-NAME", "x");
        assert!(matches!(command_line(&c), Err(SshError::EnvName { .. })));
        let c = Cmd::new(["true"]).env("1X", "x");
        assert!(command_line(&c).is_err());
    }

    #[test]
    fn preferred_has_no_legacy_algorithms() {
        let p = preferred(&["ecdsa-sha2-nistp256".to_owned()]);
        assert!(p.cipher.iter().all(|c| !c.as_ref().contains("cbc")));
        assert!(p.mac.iter().all(|m| !m.as_ref().contains("sha1")));
        assert!(
            !p.key
                .iter()
                .any(|a| matches!(a, Algorithm::Rsa { hash: None }))
        );
        assert_eq!(p.key[0].as_str(), "ecdsa-sha2-nistp256");
        let p = preferred(&[]);
        assert_eq!(p.key[0], Algorithm::Ed25519);
    }

    #[test]
    fn ipv6_address_is_bracketed() {
        let cfg = SshConfig::new(
            "n",
            "fe80::1",
            "u",
            Auth::Agent,
            crate::HostKeyPolicy::Pinned(String::new()),
        )
        .port(2222);
        assert_eq!(addr(&cfg), "[fe80::1]:2222");
    }
}

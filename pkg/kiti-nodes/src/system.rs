// SPDX-License-Identifier: Apache-2.0
//! Operating-system settings kiti applies to SSH-reached nodes, whatever
//! the cluster provider: time synchronisation (`spec.host.ntp`) and,
//! on request, swap.

use kiti_exec::Cmd;

use crate::{NodesError, PendingRestart, Remote};

/// Marks the block kiti manages inside a file it shares with the OS.
const BEGIN: &str = "# BEGIN kiti: spec.host.ntp";
const END: &str = "# END kiti";

/// chrony configuration files, Debian layout first.
const CHRONY_CONFS: [(&str, &str); 2] = [
    ("/etc/chrony/chrony.conf", "chrony"),
    ("/etc/chrony.conf", "chronyd"),
];
const TIMESYNCD_BINS: [&str; 2] = [
    "/usr/lib/systemd/systemd-timesyncd",
    "/lib/systemd/systemd-timesyncd",
];
const TIMESYNCD_DROPIN: &str = "/etc/systemd/timesyncd.conf.d/kiti.conf";

/// Which time daemon was configured on a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeSync {
    Chrony,
    Timesyncd,
}

/// `existing` chrony configuration with kiti's block listing `servers`
/// (`server <s> iburst`). The block is dropped when the configuration
/// already uses every server outside it (cloud-init's `ntp` module wrote
/// them, for example), so no source is listed twice.
pub fn chrony_conf(existing: &str, servers: &[String]) -> String {
    let mut out = String::new();
    let mut inside = false;
    let mut listed = Vec::new();
    for line in existing.lines() {
        if line.trim() == BEGIN {
            inside = true;
            continue;
        }
        if inside {
            inside = line.trim() != END;
            continue;
        }
        let mut words = line.split_whitespace();
        if let (Some("server" | "pool"), Some(host)) = (words.next(), words.next()) {
            listed.push(host.to_owned());
        }
        out.push_str(line);
        out.push('\n');
    }
    if servers.iter().all(|s| listed.contains(s)) {
        return out;
    }
    if !out.is_empty() && !out.ends_with("\n\n") {
        out.push('\n');
    }
    out.push_str(BEGIN);
    out.push('\n');
    for s in servers {
        out.push_str("server ");
        out.push_str(s);
        out.push_str(" iburst\n");
    }
    out.push_str(END);
    out.push('\n');
    out
}

/// systemd-timesyncd drop-in with `servers`.
pub fn timesyncd_conf(servers: &[String]) -> String {
    format!(
        "# Managed by kiti (spec.host.ntp)\n[Time]\nNTP={}\n",
        servers.join(" ")
    )
}

/// On a node from before the time configuration changes until the time
/// service restarted (see [`PendingRestart`]).
const NTP_RESTART_FILE: &str = "/var/lib/kiti/ntp-pending";

/// Point the node's time daemon at `servers`: chrony when installed, else
/// systemd-timesyncd, else chrony is installed from the node's package
/// repositories. Idempotent; returns `None` when `servers` is empty, and
/// whether a file changed otherwise.
pub async fn configure_ntp(
    r: &Remote,
    servers: &[String],
) -> Result<Option<(TimeSync, bool)>, NodesError> {
    if servers.is_empty() {
        return Ok(None);
    }
    if let Some(done) = chrony(r, servers).await? {
        return Ok(Some((TimeSync::Chrony, done)));
    }
    if timesyncd_installed(r).await? {
        let mut pending = PendingRestart::load(r, NTP_RESTART_FILE).await?;
        let changed = pending
            .write(TIMESYNCD_DROPIN, timesyncd_conf(servers).as_bytes(), 0o644)
            .await?;
        restart_if(r, "systemd-timesyncd", pending.needed()).await?;
        pending.done().await?;
        return Ok(Some((TimeSync::Timesyncd, changed)));
    }
    install_chrony(r).await?;
    match chrony(r, servers).await? {
        Some(done) => Ok(Some((TimeSync::Chrony, done))),
        None => Err(NodesError::NoTimeSync {
            node: r.name.clone(),
            reason: "chrony was installed but no chrony.conf was found".into(),
        }),
    }
}

/// Configure chrony if installed: `None` when it is not.
async fn chrony(r: &Remote, servers: &[String]) -> Result<Option<bool>, NodesError> {
    for (path, unit) in CHRONY_CONFS {
        let Some(current) = r.read(path).await? else {
            continue;
        };
        let current = String::from_utf8_lossy(&current);
        let want = chrony_conf(&current, servers);
        let mut pending = PendingRestart::load(r, NTP_RESTART_FILE).await?;
        let changed = want != current && pending.write(path, want.as_bytes(), 0o644).await?;
        restart_if(r, unit, pending.needed()).await?;
        pending.done().await?;
        tracing::info!(node = %r.name, path, changed, "chrony configured");
        return Ok(Some(changed));
    }
    Ok(None)
}

async fn timesyncd_installed(r: &Remote) -> Result<bool, NodesError> {
    for b in TIMESYNCD_BINS {
        if r.exists(b).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn restart_if(r: &Remote, unit: &str, restart: bool) -> Result<(), NodesError> {
    r.systemctl(&["enable", "--quiet", unit]).await?;
    if restart {
        r.systemctl(&["restart", unit]).await?;
    } else if !r.is_active(unit).await? {
        r.systemctl(&["start", unit]).await?;
    }
    Ok(())
}

/// The node's package manager installs chrony; fails on nodes without a
/// reachable repository.
async fn install_chrony(r: &Remote) -> Result<(), NodesError> {
    let managers: [(&str, &[&str]); 3] = [
        ("apt-get", &["apt-get", "install", "-y", "-q", "chrony"]),
        ("dnf", &["dnf", "install", "-y", "-q", "chrony"]),
        (
            "zypper",
            &["zypper", "--non-interactive", "install", "chrony"],
        ),
    ];
    for (tool, argv) in managers {
        if !r
            .probe(["sh", "-c", "command -v \"$1\"", "sh", tool])
            .await?
        {
            continue;
        }
        tracing::info!(node = %r.name, tool, "installing chrony");
        let cmd = Cmd::new(argv.iter().copied())
            .sudo(true)
            .env("DEBIAN_FRONTEND", "noninteractive")
            .timeout(std::time::Duration::from_mins(5));
        return match r.transport.exec(&cmd).await? {
            o if o.success() => Ok(()),
            o => Err(NodesError::NoTimeSync {
                node: r.name.clone(),
                reason: format!(
                    "`{}` failed: {}",
                    argv.join(" "),
                    kiti_core::redact::redact(String::from_utf8_lossy(&o.stderr).trim())
                ),
            }),
        };
    }
    Err(NodesError::NoTimeSync {
        node: r.name.clone(),
        reason: "neither chrony nor systemd-timesyncd is installed, and no package manager found"
            .into(),
    })
}

/// Drop-in path of the proxy environment for `unit`.
pub fn proxy_dropin_path(unit: &str) -> String {
    format!("/etc/systemd/system/{unit}.service.d/http-proxy.conf")
}

/// Whether [`configure_proxy`] would change nothing.
pub(crate) async fn proxy_configured(
    r: &Remote,
    dropin: Option<&secrecy::SecretString>,
    units: &[&str],
) -> Result<bool, NodesError> {
    use secrecy::ExposeSecret as _;
    for unit in units {
        let path = proxy_dropin_path(unit);
        let same = match dropin {
            Some(d) => r.holds(&path, d.expose_secret().as_bytes(), 0o600).await?,
            None => !r.exists(&path).await?,
        };
        if !same {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Give each of `units` the kit's proxy environment (`dropin`, from
/// `kiti_day0::node_proxy_files`; it may hold the proxy login, so the
/// file is 0600), or remove kiti's drop-in when the kit has no proxy.
/// Reloads systemd when something changed; restarting the units is the
/// caller's. Returns whether anything changed.
pub async fn configure_proxy(
    r: &Remote,
    dropin: Option<&secrecy::SecretString>,
    units: &[&str],
) -> Result<bool, NodesError> {
    use secrecy::ExposeSecret as _;
    let mut changed = false;
    for unit in units {
        let path = proxy_dropin_path(unit);
        match dropin {
            Some(d) => changed |= r.write(&path, d.expose_secret().as_bytes(), 0o600).await?,
            None if r.exists(&path).await? => {
                r.remove(&[path.as_str()]).await?;
                changed = true;
            }
            None => {}
        }
    }
    if changed {
        r.systemctl(&["daemon-reload"]).await?;
    }
    Ok(changed)
}

/// `fstab` with every active swap entry commented out (`#kiti-swap# …`).
pub fn fstab_without_swap(fstab: &str) -> String {
    let mut out = String::with_capacity(fstab.len());
    for line in fstab.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if !line.trim_start().starts_with('#') && fields.get(2) == Some(&"swap") {
            out.push_str("#kiti-swap# ");
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Active swap devices, from `/proc/swaps`.
pub fn active_swaps(proc_swaps: &str) -> Vec<String> {
    proc_swaps
        .lines()
        .skip(1)
        .filter_map(|l| l.split_whitespace().next())
        .map(str::to_owned)
        .collect()
}

/// Turn swap off now and at every boot: `swapoff -a`, swap entries in
/// `/etc/fstab` commented out, every swap unit masked. Returns whether
/// anything changed.
pub async fn disable_swap(r: &Remote) -> Result<bool, NodesError> {
    let mut changed = false;
    if let Some(fstab) = r.read("/etc/fstab").await? {
        let fstab = String::from_utf8_lossy(&fstab);
        let want = fstab_without_swap(&fstab);
        if want != fstab {
            r.write("/etc/fstab", want.as_bytes(), 0o644).await?;
            changed = true;
        }
    }
    let units = r
        .run([
            "systemctl",
            "list-units",
            "--type=swap",
            "--all",
            "--plain",
            "--no-legend",
        ])
        .await?
        .stdout_str();
    for unit in units.lines().filter_map(|l| l.split_whitespace().next()) {
        if std::path::Path::new(unit)
            .extension()
            .is_some_and(|e| e == "swap")
        {
            r.systemctl(&["mask", "--now", unit]).await?;
            changed = true;
        }
    }
    let swaps = r.read("/proc/swaps").await?.unwrap_or_default();
    if !active_swaps(&String::from_utf8_lossy(&swaps)).is_empty() {
        r.run(["swapoff", "-a"]).await?;
        changed = true;
    }
    if changed {
        tracing::info!(node = %r.name, "swap disabled");
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use kiti_exec::{ExecError, Output, Transport};

    use super::*;

    fn servers(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn chrony_block_is_added_replaced_and_dropped() {
        let base = "pool 2.pool.ntp.org iburst\ndriftfile /var/lib/chrony/drift\n";
        let one = chrony_conf(base, &servers(&["10.0.0.1"]));
        assert_eq!(
            one,
            format!("{base}\n{BEGIN}\nserver 10.0.0.1 iburst\n{END}\n")
        );
        // Idempotent, and replaced rather than appended.
        assert_eq!(chrony_conf(&one, &servers(&["10.0.0.1"])), one);
        let two = chrony_conf(&one, &servers(&["a.example", "b.example"]));
        assert_eq!(two.matches(BEGIN).count(), 1);
        assert!(two.contains("server a.example iburst\nserver b.example iburst\n"));
        assert!(!two.contains("10.0.0.1"));
        // Already listed by the OS (cloud-init): no duplicate sources.
        let cloud = "server 10.0.0.1 iburst\n";
        assert_eq!(chrony_conf(cloud, &servers(&["10.0.0.1"])), cloud);
        assert_eq!(
            chrony_conf(&one, &servers(&["2.pool.ntp.org"])),
            format!("{base}\n")
        );
    }

    #[test]
    fn timesyncd_dropin() {
        assert_eq!(
            timesyncd_conf(&servers(&["a", "b"])),
            "# Managed by kiti (spec.host.ntp)\n[Time]\nNTP=a b\n"
        );
    }

    #[test]
    fn swap_entries_are_commented_once() {
        let fstab =
            "UUID=1 / ext4 defaults 0 1\n/swap.img none swap sw 0 0\n# /old none swap sw 0 0\n";
        let out = fstab_without_swap(fstab);
        assert_eq!(
            out,
            "UUID=1 / ext4 defaults 0 1\n#kiti-swap# /swap.img none swap sw 0 0\n# /old none swap sw 0 0\n"
        );
        assert_eq!(fstab_without_swap(&out), out);
        let swaps = "Filename Type Size Used Priority\n/swap.img file 1024 0 -2\n/dev/zram0 partition 8 0 100\n";
        assert_eq!(active_swaps(swaps), ["/swap.img", "/dev/zram0"]);
        assert!(active_swaps("Filename Type Size Used Priority\n").is_empty());
    }

    /// A node with a file map; records the commands it is asked to run.
    #[derive(Debug, Default)]
    struct Fake {
        files: Mutex<BTreeMap<String, (Vec<u8>, u32)>>,
        log: Mutex<Vec<String>>,
        installable: bool,
        /// Commands holding this fail.
        failing: Mutex<Option<&'static str>>,
    }

    fn ok(stdout: &str) -> Output {
        Output {
            code: Some(0),
            stdout: stdout.as_bytes().to_vec(),
            stderr: Vec::new(),
        }
    }

    fn fail() -> Output {
        Output {
            code: Some(1),
            stdout: Vec::new(),
            stderr: Vec::new(),
        }
    }

    #[async_trait]
    impl Transport for Fake {
        fn target(&self) -> &'static str {
            "fake"
        }

        async fn exec(&self, cmd: &Cmd) -> Result<Output, ExecError> {
            let argv: Vec<&str> = cmd.argv.iter().map(String::as_str).collect();
            self.log.lock().unwrap().push(argv.join(" "));
            let mut files = self.files.lock().unwrap();
            if let Some(f) = *self.failing.lock().unwrap()
                && argv.join(" ").contains(f)
            {
                return Ok(fail());
            }
            Ok(match argv.as_slice() {
                ["test", "-e", p] => {
                    if files.contains_key(*p) {
                        ok("")
                    } else {
                        fail()
                    }
                }
                ["sha256sum", "--", p] => match files.get(*p) {
                    Some((d, _)) => ok(&format!(
                        "{}  {p}\n",
                        kiti_artifact::Digest::compute(kiti_artifact::Algorithm::Sha256, d).hex()
                    )),
                    None => fail(),
                },
                ["stat", "-c", "%a", "--", p] => match files.get(*p) {
                    Some((_, m)) => ok(&format!("{m:o}\n")),
                    None => fail(),
                },
                ["sh", "-c", _, "sh", "apt-get"] => {
                    if self.installable {
                        ok("/usr/bin/apt-get")
                    } else {
                        fail()
                    }
                }
                ["apt-get", ..] => {
                    files.insert(
                        "/etc/chrony/chrony.conf".into(),
                        (b"pool x\n".to_vec(), 0o644),
                    );
                    ok("")
                }
                ["sh", "-c", _, "sh", p] if p.starts_with('/') => {
                    ok(if files.contains_key(*p) { "yes" } else { "no" })
                }
                ["rm", .., p] => {
                    files.remove(*p);
                    ok("")
                }
                ["sh", "-c", ..] | ["systemctl", "is-active", ..] => fail(),
                _ => ok(""),
            })
        }

        async fn put(&self, data: &[u8], dst: &Path, mode: u32, _: bool) -> Result<(), ExecError> {
            let p = dst.to_string_lossy().into_owned();
            self.log.lock().unwrap().push(format!("put {p}"));
            self.files.lock().unwrap().insert(p, (data.to_vec(), mode));
            Ok(())
        }

        async fn get(&self, src: &Path, _: bool) -> Result<Vec<u8>, ExecError> {
            Ok(self.files.lock().unwrap()[&*src.to_string_lossy()]
                .0
                .clone())
        }

        async fn get_file(&self, _: &Path, _: &Path, _: bool) -> Result<(), ExecError> {
            unimplemented!("not used here")
        }
    }

    fn remote(f: &Arc<Fake>) -> Remote {
        Remote::new("n1", Arc::clone(f) as Arc<dyn Transport>)
    }

    fn take_log(f: &Fake) -> Vec<String> {
        std::mem::take(&mut *f.log.lock().unwrap())
    }

    #[tokio::test]
    async fn ntp_configures_chrony_idempotently() {
        let f = Arc::new(Fake::default());
        f.files.lock().unwrap().insert(
            "/etc/chrony.conf".into(),
            (b"pool 2.pool.ntp.org iburst\n".to_vec(), 0o644),
        );
        let r = remote(&f);
        let s = servers(&["10.0.0.1"]);
        assert_eq!(configure_ntp(&r, &[]).await.unwrap(), None);
        assert_eq!(
            configure_ntp(&r, &s).await.unwrap(),
            Some((TimeSync::Chrony, true))
        );
        let log = take_log(&f);
        assert!(log.contains(&"put /etc/chrony.conf".to_owned()), "{log:?}");
        assert!(
            log.contains(&"systemctl restart chronyd".to_owned()),
            "{log:?}"
        );
        let conf = f.files.lock().unwrap()["/etc/chrony.conf"].0.clone();
        assert!(
            String::from_utf8(conf)
                .unwrap()
                .contains("server 10.0.0.1 iburst")
        );

        assert_eq!(
            configure_ntp(&r, &s).await.unwrap(),
            Some((TimeSync::Chrony, false))
        );
        let log = take_log(&f);
        assert!(
            !log.iter()
                .any(|l| l.starts_with("put ") || l.contains("restart")),
            "{log:?}"
        );
        assert!(
            log.contains(&"systemctl start chronyd".to_owned()),
            "{log:?}"
        );
    }

    #[tokio::test]
    async fn ntp_makes_up_for_an_interrupted_restart() {
        let chrony = ("/etc/chrony.conf", "chronyd");
        let timesyncd = ("/usr/lib/systemd/systemd-timesyncd", "systemd-timesyncd");
        for (present, unit) in [chrony, timesyncd] {
            let f = Arc::new(Fake::default());
            f.files
                .lock()
                .unwrap()
                .insert(present.into(), (Vec::new(), 0o644));
            let r = remote(&f);
            let s = servers(&["10.0.0.1"]);
            // The configuration is written, then the restart does not happen.
            *f.failing.lock().unwrap() = Some("systemctl restart");
            assert!(configure_ntp(&r, &s).await.is_err());
            *f.failing.lock().unwrap() = None;
            take_log(&f);
            let restart = format!("systemctl restart {unit}");
            configure_ntp(&r, &s).await.unwrap();
            let log = take_log(&f);
            assert!(log.contains(&restart), "{log:?}");
            // Once is enough.
            configure_ntp(&r, &s).await.unwrap();
            let log = take_log(&f);
            assert!(!log.contains(&restart), "{log:?}");
        }
    }

    #[tokio::test]
    async fn ntp_falls_back_to_timesyncd_then_installs_chrony() {
        let f = Arc::new(Fake::default());
        f.files.lock().unwrap().insert(
            "/usr/lib/systemd/systemd-timesyncd".into(),
            (Vec::new(), 0o755),
        );
        let r = remote(&f);
        assert_eq!(
            configure_ntp(&r, &servers(&["a", "b"])).await.unwrap(),
            Some((TimeSync::Timesyncd, true))
        );
        assert_eq!(
            f.files.lock().unwrap()[TIMESYNCD_DROPIN].0,
            timesyncd_conf(&servers(&["a", "b"])).into_bytes()
        );

        let bare = Arc::new(Fake::default());
        let err = configure_ntp(&remote(&bare), &servers(&["a"]))
            .await
            .unwrap_err();
        assert!(matches!(err, NodesError::NoTimeSync { .. }), "{err}");

        let online = Arc::new(Fake {
            installable: true,
            ..Fake::default()
        });
        assert_eq!(
            configure_ntp(&remote(&online), &servers(&["a"]))
                .await
                .unwrap(),
            Some((TimeSync::Chrony, true))
        );
        assert!(take_log(&online).contains(&"systemctl restart chrony".to_owned()));
    }

    #[tokio::test]
    async fn proxy_dropins_are_written_and_removed() {
        let f = Arc::new(Fake::default());
        let r = remote(&f);
        let d =
            secrecy::SecretString::from("[Service]\nEnvironment=\"HTTPS_PROXY=http://p:3128\"\n");
        assert!(
            configure_proxy(&r, Some(&d), &["containerd", "kubelet"])
                .await
                .unwrap()
        );
        let p = proxy_dropin_path("kubelet");
        assert_eq!(f.files.lock().unwrap()[&p].1, 0o600);
        assert!(take_log(&f).contains(&"systemctl daemon-reload".to_owned()));
        assert!(
            !configure_proxy(&r, Some(&d), &["containerd", "kubelet"])
                .await
                .unwrap()
        );
        assert!(!take_log(&f).contains(&"systemctl daemon-reload".to_owned()));
        assert!(configure_proxy(&r, None, &["kubelet"]).await.unwrap());
        assert!(
            take_log(&f)
                .iter()
                .any(|l| l.starts_with("rm -rf -- /etc/systemd/system/kubelet"))
        );
    }

    #[tokio::test]
    async fn swap_is_disabled_persistently() {
        let f = Arc::new(Fake::default());
        f.files.lock().unwrap().insert(
            "/etc/fstab".into(),
            (b"/swap.img none swap sw 0 0\n".to_vec(), 0o644),
        );
        let r = remote(&f);
        assert!(disable_swap(&r).await.unwrap());
        let fstab = f.files.lock().unwrap()["/etc/fstab"].0.clone();
        assert!(
            String::from_utf8(fstab)
                .unwrap()
                .starts_with("#kiti-swap# ")
        );
        take_log(&f);
        assert!(!disable_swap(&r).await.unwrap());
        assert!(!take_log(&f).iter().any(|l| l.starts_with("put ")));
    }
}

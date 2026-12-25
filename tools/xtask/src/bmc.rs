// SPDX-License-Identifier: Apache-2.0
//! `cargo xtask bmc up|down`: a bare-metal lab of empty machines that boot
//! from the network, each behind a Redfish BMC.
//!
//! - Docker network `<prefix>-net`, `172.30.<subnet>.0/24`, whose host-side
//!   bridge is named `<prefix>-br` and carries the Day-0 host address
//!   `172.30.<subnet>.1`. Docker hands out no DHCP there: the provisioning
//!   services (dnsmasq) on the host do. With `--isolated` it is an
//!   `--internal` network: the machines reach the Day-0 host and nothing
//!   beyond it.
//! - Privileged container `<prefix>-lab` (`172.30.<subnet>.2`) bridging N
//!   QEMU/KVM machines `bm-1..bm-N` onto that network (MAC
//!   `52:54:00:30:<subnet hex>:0<i>`, intended address `172.30.<subnet>.1<i>`)
//!   and serving Redfish on plain HTTP port 8000
//!   (`redfish+http://172.30.<subnet>.2:8000/redfish/v1/Systems/bm-<i>`),
//!   or with `--tls` on HTTPS with a certificate from a test CA
//!   (`redfish+https://…`, the CA in `--dir`/`bmc-ca.crt`). Each machine has
//!   a virtio disk (`--disk`), optionally a second disk (`--disk2`, virtio
//!   or `--disk2-bus nvme`) that comes first in the disk boot order, and a
//!   virtual CD drive for Redfish virtual media.
//!   Machines are powered off until a BMC powers them on.
//! - Disks live in the Docker volume `<prefix>-disks`.
//!
//! `up` writes into `--dir`: `bmc-password` (0600), `bmc-ca.crt` (with
//! `--tls`) and `nodes.yaml`, a kit
//! `spec.nodes` fragment plus the matching `provisioningNetwork` values.
//! `down` removes the container, the volume and the network.
//!
//! Test use only: the lab container is privileged.

use std::fmt::Write as _;
use std::io::Read as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const IMAGE: &str = "kiti-test-bmc:local";
const LABEL: &str = "dev.kiti.test-bmc";
const REDFISH_PORT: u16 = 8000;
const BMC_USER: &str = "admin";

struct Lab {
    prefix: String,
    subnet: u8,
}

impl Lab {
    fn network(&self) -> String {
        format!("{}-net", self.prefix)
    }
    fn bridge(&self) -> String {
        format!("{}-br", self.prefix)
    }
    fn container(&self) -> String {
        format!("{}-lab", self.prefix)
    }
    fn volume(&self) -> String {
        format!("{}-disks", self.prefix)
    }
    fn label(&self) -> String {
        format!("{LABEL}={}", self.prefix)
    }
    fn ip(&self, host: u8) -> String {
        format!("172.30.{}.{host}", self.subnet)
    }
    fn mac(&self, i: u8) -> String {
        format!("52:54:00:30:{:02x}:{i:02x}", self.subnet)
    }
}

fn run(cmd: &mut Command) -> Result<String, String> {
    let out = cmd
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("{cmd:?}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{cmd:?} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn docker() -> Command {
    Command::new("docker")
}

pub(crate) fn main(args: &[String]) -> Result<(), String> {
    let flag = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let num = |name: &str, default: u32| -> Result<u32, String> {
        flag(name).map_or(Ok(default), |v| {
            v.parse().map_err(|e| format!("{name}: {e}"))
        })
    };
    let prefix = flag("--prefix").unwrap_or_else(|| "kiti-bm".into());
    if prefix.len() > 12 {
        // `<prefix>-br` must fit a Linux interface name (15 characters).
        return Err("--prefix must be at most 12 characters".into());
    }
    let lab = Lab {
        prefix,
        subnet: u8::try_from(num("--subnet", 60)?).map_err(|e| format!("--subnet: {e}"))?,
    };
    match args.first().map(String::as_str) {
        Some("up") => {
            let count = num("--count", 1)?;
            if !(1..=9).contains(&count) {
                return Err("--count must be 1..=9".into());
            }
            let dir = PathBuf::from(flag("--dir").ok_or("--dir DIR is required")?);
            let mode = match flag("--boot-mode").as_deref() {
                None | Some("legacy") => "Legacy",
                Some("uefi") => "UEFI",
                Some(m) => return Err(format!("--boot-mode: `{m}` is not legacy|uefi")),
            };
            up(
                &lab,
                &Up {
                    count: u8::try_from(count).expect("checked"),
                    memory: num("--memory", 3072)?,
                    disk: num("--disk", 20)?,
                    cpus: num("--cpus", 2)?,
                    disk2: num("--disk2", 0)?,
                    disk2_bus: match flag("--disk2-bus").as_deref() {
                        None | Some("virtio") => "virtio",
                        Some("nvme") => "nvme",
                        Some(b) => return Err(format!("--disk2-bus: `{b}` is not virtio|nvme")),
                    },
                    tls: args.iter().any(|a| a == "--tls"),
                    isolated: args.iter().any(|a| a == "--isolated"),
                    mode,
                },
                &dir,
            )
        }
        Some("down") => down(&lab),
        _ => Err(
            "usage: cargo xtask bmc up --dir DIR [--count N] [--prefix P] [--subnet 0-255] \
                  [--memory MiB] [--disk GiB] [--disk2 GiB] \
                  [--disk2-bus virtio|nvme] [--cpus N] [--boot-mode legacy|uefi] \
                  [--tls] [--isolated] \
                  | bmc down [--prefix P]"
                .into(),
        ),
    }
}

struct Up {
    count: u8,
    memory: u32,
    disk: u32,
    cpus: u32,
    /// Size of a second disk in GiB; 0: none.
    disk2: u32,
    /// Its bus: `virtio` or `nvme`.
    disk2_bus: &'static str,
    /// Serve Redfish on HTTPS with a certificate from a test CA.
    tls: bool,
    /// A Docker `--internal` network: no route beyond the Day-0 host.
    isolated: bool,
    mode: &'static str,
}

fn up(lab: &Lab, opts: &Up, dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let dir = dir.canonicalize().map_err(|e| e.to_string())?;
    let context = super::root().join("tests/bmc");
    eprintln!("building {IMAGE}");
    run(docker()
        .args(["build", "-q", "-t", IMAGE, "-f"])
        .arg(context.join("Containerfile"))
        .arg(&context))?;

    let network = lab.network();
    if run(docker().args(["network", "inspect", &network])).is_err() {
        let internal: &[&str] = if opts.isolated { &["--internal"] } else { &[] };
        run(docker().args(["network", "create"]).args(internal).args([
            "--subnet",
            &format!("172.30.{}.0/24", lab.subnet),
            "--gateway",
            &lab.ip(1),
            // Docker assigns container addresses from .0/29 only; .2 is
            // the lab, the machines use .11.., DHCP gives .100...
            "--ip-range",
            &format!("172.30.{}.0/29", lab.subnet),
            "-o",
            &format!("com.docker.network.bridge.name={}", lab.bridge()),
            "--label",
            &lab.label(),
            &network,
        ]))?;
    }

    let pw_file = dir.join("bmc-password");
    if !pw_file.exists() {
        let mut raw = [0u8; 18];
        std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut raw))
            .map_err(|e| e.to_string())?;
        let pw: String = raw.iter().fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });
        std::fs::write(&pw_file, format!("{pw}\n")).map_err(|e| e.to_string())?;
    }
    std::fs::set_permissions(&pw_file, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| e.to_string())?;
    let password = std::fs::read_to_string(&pw_file).map_err(|e| e.to_string())?;

    let container = lab.container();
    if run(docker().args(["container", "inspect", &container])).is_err() {
        let mut cmd = docker();
        cmd.args(["run", "-d"]);
        if opts.tls {
            cmd.args(["-e", &format!("BMC_TLS={}", lab.ip(2))]);
        }
        cmd.args([
            "--name",
            &container,
            "--hostname",
            &container,
            "--label",
            &lab.label(),
            "--privileged",
            "--network",
            &network,
            "--ip",
            &lab.ip(2),
            "-v",
            &format!("{}:/var/lib/bmc", lab.volume()),
            "-v",
            &format!("{}:/run/bmc-password:ro", pw_file.display()),
            IMAGE,
            "--port",
            &REDFISH_PORT.to_string(),
            "--user",
            BMC_USER,
            "--password-file",
            "/run/bmc-password",
            "--memory",
            &opts.memory.to_string(),
            "--cpus",
            &opts.cpus.to_string(),
            "--disk",
            &opts.disk.to_string(),
            "--disk2",
            &opts.disk2.to_string(),
            "--disk2-bus",
            opts.disk2_bus,
            "--boot-mode",
            opts.mode,
        ]);
        for i in 1..=opts.count {
            cmd.args(["--machine", &format!("bm-{i}={}", lab.mac(i))]);
        }
        eprintln!("starting {container} ({} machines)", opts.count);
        run(&mut cmd)?;
    }
    let ca = opts.tls.then(|| dir.join("bmc-ca.crt"));
    wait_redfish(lab, password.trim(), ca.as_deref())?;

    let scheme = if opts.tls { "https" } else { "http" };
    let base = format!("redfish+{scheme}://{}:{REDFISH_PORT}", lab.ip(2));
    let ca_line = ca
        .as_ref()
        .map(|p| format!("      caFile: {}\n", p.display()))
        .unwrap_or_default();
    let mut yaml = format!(
        "# Generated by `cargo xtask bmc up` ({} boot, {} MiB per machine).\nnodes:\n",
        opts.mode, opts.memory
    );
    for i in 1..=opts.count {
        let roles = if i == 1 {
            "[control-plane, etcd]"
        } else {
            "[worker]"
        };
        let _ = write!(
            yaml,
            "  - name: bm-{i}\n    address: {}\n    mac: \"{}\"\n    roles: {roles}\n    bmc:\n      \
             address: {base}/redfish/v1/Systems/bm-{i}\n      username: {BMC_USER}\n      \
             password: {{ file: {} }}\n{ca_line}",
            lab.ip(10 + i),
            lab.mac(i),
            pw_file.display()
        );
    }
    let _ = write!(
        yaml,
        "provisioningNetwork:\n  interface: {}\n  address: {}\n  rangeStart: {}\n  rangeEnd: {}\n  \
         gateway: {}\n",
        lab.bridge(),
        lab.ip(1),
        lab.ip(100),
        lab.ip(199),
        lab.ip(1)
    );
    let out = dir.join("nodes.yaml");
    std::fs::write(&out, yaml).map_err(|e| e.to_string())?;
    println!("{}", out.display());
    Ok(())
}

/// Wait until Redfish answers; with `ca`, first copy the lab's test CA
/// there and verify the server against it.
fn wait_redfish(lab: &Lab, password: &str, ca: Option<&Path>) -> Result<(), String> {
    let scheme = if ca.is_some() { "https" } else { "http" };
    let url = format!("{scheme}://{}:{REDFISH_PORT}/redfish/v1/Systems", lab.ip(2));
    let deadline = Instant::now() + Duration::from_mins(1);
    loop {
        let copied = ca.is_none_or(|ca| {
            run(docker()
                .arg("cp")
                .arg(format!("{}:/var/lib/bmc/tls/ca.crt", lab.container()))
                .arg(ca))
            .is_ok()
        });
        let mut curl = Command::new("curl");
        curl.args(["-sf", "-o", "/dev/null", "-u"])
            .arg(format!("{BMC_USER}:{password}"));
        if let Some(ca) = ca {
            curl.arg("--cacert").arg(ca);
        }
        let ok = copied && curl.arg(&url).status().is_ok_and(|s| s.success());
        if ok {
            return Ok(());
        }
        if Instant::now() > deadline {
            let logs =
                run(docker().args(["logs", "--tail", "20", &lab.container()])).unwrap_or_default();
            return Err(format!("{url}: no answer after 60s\n{logs}"));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn down(lab: &Lab) -> Result<(), String> {
    let ids = run(docker().args(["ps", "-aq", "--filter", &format!("label={}", lab.label())]))?;
    for id in ids.split_whitespace() {
        run(docker().args(["rm", "-f", "-v", id]))?;
        eprintln!("removed {}", lab.container());
    }
    let _ = run(docker().args(["volume", "rm", &lab.volume()]));
    let _ = run(docker().args(["network", "rm", &lab.network()]));
    Ok(())
}

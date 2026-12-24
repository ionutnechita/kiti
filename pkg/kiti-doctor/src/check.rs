// SPDX-License-Identifier: Apache-2.0
//! Check results and the pure rules that grade measurements.

use std::net::IpAddr;
use std::time::Duration;

use kiti_api::v1alpha1::ProvisioningNetwork;
use serde::Serialize;
use time::OffsetDateTime;

/// Stable check identifiers (documented; scripts may match on them).
pub mod ids {
    pub const HOST_RUNTIME: &str = "host.runtime";
    pub const HOST_DISK: &str = "host.disk";
    pub const HOST_MEMORY: &str = "host.memory";
    pub const KIT_LOAD: &str = "kit.load";
    pub const KIT_VALID: &str = "kit.valid";
    pub const SERVICES_CATALOG: &str = "services.catalog";
    pub const WORKSPACE: &str = "workspace.init";
    pub const PKI_CERT: &str = "pki.cert";
    pub const REGISTRY_PORT: &str = "registry.port";
    pub const REGISTRY_REACHABLE: &str = "registry.reachable";
    pub const NODE_TCP: &str = "node.tcp";
    pub const NODE_SSH: &str = "node.ssh";
    pub const NODE_SUDO: &str = "node.sudo";
    pub const NODE_ARCH: &str = "node.arch";
    pub const NODE_TIME: &str = "node.time";
    pub const NODE_BMC: &str = "node.bmc";
    pub const PROVISIONING_INTERFACE: &str = "provisioning.interface";
    pub const PROVISIONING_RANGE: &str = "provisioning.range";
}

/// Outcome of one check, ordered by severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
}

/// One check: a stable `id`, what it looked at (`target`: a node, a
/// certificate, an interface), the verdict, one line of detail and, when
/// not ok, how to fix it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub id: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub status: CheckStatus,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl Check {
    pub fn ok(id: &'static str, detail: impl Into<String>) -> Self {
        Self::new(id, CheckStatus::Ok, detail, None::<String>)
    }

    pub fn warn(id: &'static str, detail: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::new(id, CheckStatus::Warn, detail, Some(hint))
    }

    pub fn fail(id: &'static str, detail: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::new(id, CheckStatus::Fail, detail, Some(hint))
    }

    pub fn new(
        id: &'static str,
        status: CheckStatus,
        detail: impl Into<String>,
        hint: Option<impl Into<String>>,
    ) -> Self {
        Self {
            id,
            target: None,
            status,
            detail: detail.into(),
            hint: hint.map(Into::into),
        }
    }

    #[must_use]
    pub fn on(mut self, target: impl Into<String>) -> Self {
        self.target = Some(target.into());
        self
    }
}

/// Counts per status.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub ok: usize,
    pub warn: usize,
    pub fail: usize,
}

/// Everything `kiti doctor` checked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorReport {
    /// The kit's name; `None` for host-only checks.
    pub kit: Option<String>,
    pub checks: Vec<Check>,
    pub summary: Summary,
}

impl DoctorReport {
    pub fn new(kit: Option<String>, checks: Vec<Check>) -> Self {
        let mut summary = Summary::default();
        for c in &checks {
            match c.status {
                CheckStatus::Ok => summary.ok += 1,
                CheckStatus::Warn => summary.warn += 1,
                CheckStatus::Fail => summary.fail += 1,
            }
        }
        Self {
            kit,
            checks,
            summary,
        }
    }

    /// True if any check failed.
    pub fn failed(&self) -> bool {
        self.summary.fail > 0
    }
}

const GIB: u64 = 1 << 30;

/// Free space in the workspace: mirrored images and charts live there.
pub const DISK_FAIL_BELOW: u64 = 5 * GIB;
pub const DISK_WARN_BELOW: u64 = 20 * GIB;
/// Available memory; clusters on the Day-0 host itself (KIND, the Cluster
/// API management cluster) want more.
pub const MEMORY_FAIL_BELOW: u64 = GIB;
pub const MEMORY_WARN_BELOW: u64 = 2 * GIB;
pub const MEMORY_WARN_BELOW_LOCAL_CLUSTER: u64 = 4 * GIB;
/// Certificates expiring sooner than this are reported.
pub const CERT_WARN_DAYS: i64 = 30;
/// Clock skew between a node and the Day-0 host.
pub const SKEW_WARN: Duration = Duration::from_secs(3);
pub const SKEW_FAIL: Duration = Duration::from_mins(1);

/// Human size, binary units.
pub fn bytes(n: u64) -> String {
    #[expect(clippy::cast_precision_loss, reason = "display only")]
    let (f, gib) = (n as f64, GIB as f64);
    if n >= GIB {
        format!("{:.1} GiB", f / gib)
    } else {
        format!("{:.0} MiB", f / f64::from(1u32 << 20))
    }
}

fn grade(value: u64, fail_below: u64, warn_below: u64) -> CheckStatus {
    if value < fail_below {
        CheckStatus::Fail
    } else if value < warn_below {
        CheckStatus::Warn
    } else {
        CheckStatus::Ok
    }
}

pub(crate) fn disk(path: &str, free: u64) -> Check {
    let status = grade(free, DISK_FAIL_BELOW, DISK_WARN_BELOW);
    Check::new(
        ids::HOST_DISK,
        status,
        format!("{} free in {path}", bytes(free)),
        (status != CheckStatus::Ok).then(|| {
            format!(
                "free space (at least {}, {} recommended): images and charts are mirrored here",
                bytes(DISK_FAIL_BELOW),
                bytes(DISK_WARN_BELOW)
            )
        }),
    )
}

pub(crate) fn memory(available: u64, total: u64, local_cluster: bool) -> Check {
    let warn_below = if local_cluster {
        MEMORY_WARN_BELOW_LOCAL_CLUSTER
    } else {
        MEMORY_WARN_BELOW
    };
    let status = grade(available, MEMORY_FAIL_BELOW, warn_below);
    Check::new(
        ids::HOST_MEMORY,
        status,
        format!("{} available of {}", bytes(available), bytes(total)),
        (status != CheckStatus::Ok).then(|| {
            let why = if local_cluster {
                " (this kit runs a cluster on the Day-0 host)"
            } else {
                ""
            };
            format!(
                "free memory: at least {} is needed, {} recommended{why}",
                bytes(MEMORY_FAIL_BELOW),
                bytes(warn_below)
            )
        }),
    )
}

/// `MemAvailable` and `MemTotal` from `/proc/meminfo`, in bytes.
pub(crate) fn parse_meminfo(text: &str) -> Option<(u64, u64)> {
    let field = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))
            .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
            .map(|kib| kib * 1024)
    };
    Some((field("MemAvailable")?, field("MemTotal")?))
}

/// Available bytes from `df -Pk <path>` output.
pub(crate) fn parse_df(text: &str) -> Option<u64> {
    let line = text.lines().nth(1)?;
    let avail: u64 = line.split_whitespace().nth(3)?.parse().ok()?;
    Some(avail * 1024)
}

/// A certificate's validity at `now`.
pub(crate) fn certificate(
    name: &str,
    not_before: OffsetDateTime,
    not_after: OffsetDateTime,
    now: OffsetDateTime,
) -> Check {
    let days = (not_after - now).whole_days();
    let date = not_after.date();
    let renew = "`kiti init` reissues leaf certificates; an expired CA needs a new workspace PKI";
    let check = if now < not_before {
        Check::fail(
            ids::PKI_CERT,
            format!("not valid before {}", not_before.date()),
            "check the Day-0 host clock",
        )
    } else if now >= not_after {
        Check::fail(ids::PKI_CERT, format!("expired on {date}"), renew)
    } else if days < CERT_WARN_DAYS {
        Check::warn(
            ids::PKI_CERT,
            format!("expires in {days} days ({date})"),
            renew,
        )
    } else {
        Check::ok(ids::PKI_CERT, format!("valid until {date} ({days} days)"))
    };
    check.on(name)
}

/// Skew of a node's clock: `remote` (seconds since the epoch) against the
/// midpoint of the local times before and after asking.
pub(crate) fn skew_secs(remote: f64, before: f64, after: f64) -> f64 {
    remote - f64::midpoint(before, after)
}

pub(crate) fn time_skew(node: &str, skew: f64) -> Check {
    let abs = Duration::from_secs_f64(skew.abs());
    let detail = format!("{skew:+.1}s against the Day-0 host");
    let hint = "synchronise the clocks (NTP, `spec.host.ntp`): certificates and tokens need them";
    let check = if abs >= SKEW_FAIL {
        Check::fail(ids::NODE_TIME, detail, hint)
    } else if abs >= SKEW_WARN {
        Check::warn(ids::NODE_TIME, detail, hint)
    } else {
        Check::ok(ids::NODE_TIME, detail)
    };
    check.on(node)
}

/// `date +%s.%N` (or plain `%s` where `%N` is unsupported).
pub(crate) fn parse_epoch(text: &str) -> Option<f64> {
    let t = text.trim();
    t.parse::<f64>()
        .ok()
        .or_else(|| t.split('.').next()?.parse::<f64>().ok())
        .filter(|v| v.is_finite())
}

/// The provisioning network's DHCP range: ordered, inside the subnet, not
/// covering the host's own address.
pub(crate) fn dhcp_range(net: &ProvisioningNetwork) -> Check {
    let (s, e) = (net.range_start, net.range_end);
    let subnet = format!("{}/{}", net.address, net.prefix());
    let problem = if s.is_ipv4() != e.is_ipv4() || s > e {
        Some(format!("{s}-{e} is not an ascending range"))
    } else if !net.contains(s) || !net.contains(e) {
        Some(format!("{s}-{e} is not inside {subnet}"))
    } else if s <= net.address && net.address <= e {
        Some(format!("{s}-{e} contains the host's own {}", net.address))
    } else {
        net.gateway
            .filter(|g| !net.contains(*g))
            .map(|g| format!("gateway {g} is not inside {subnet}"))
    };
    let check = match problem {
        Some(p) => Check::fail(
            ids::PROVISIONING_RANGE,
            p,
            "fix `rangeStart`/`rangeEnd` (and `prefixLength`) of the provisioning network",
        ),
        None => Check::ok(ids::PROVISIONING_RANGE, format!("{s}-{e} inside {subnet}")),
    };
    check.on(&net.interface)
}

/// One interface from `ip -j addr show dev <name>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Interface {
    pub state: String,
    pub addresses: Vec<(IpAddr, u8)>,
}

pub(crate) fn parse_ip_addr(json: &str) -> Option<Interface> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let i = v.as_array()?.first()?;
    let addresses = i["addr_info"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    let ip = x["local"].as_str()?.parse().ok()?;
                    let len = u8::try_from(x["prefixlen"].as_u64()?).ok()?;
                    Some((ip, len))
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Interface {
        state: i["operstate"].as_str().unwrap_or("UNKNOWN").to_owned(),
        addresses,
    })
}

/// The provisioning interface carries the network's `address`.
pub(crate) fn interface(net: &ProvisioningNetwork, found: Option<&Interface>) -> Check {
    let name = &net.interface;
    let want = format!("{}/{}", net.address, net.prefix());
    let check = match found {
        None => Check::fail(
            ids::PROVISIONING_INTERFACE,
            format!("no interface `{name}` on the Day-0 host"),
            "create it (bridge or NIC on the provisioning network) or fix `interface`",
        ),
        Some(i) => match i.addresses.iter().find(|(a, _)| *a == net.address) {
            None => Check::fail(
                ids::PROVISIONING_INTERFACE,
                format!("`{name}` does not carry {}", net.address),
                format!("`ip addr add {want} dev {name}`, persistently"),
            ),
            Some((_, len)) if *len != net.prefix() => Check::warn(
                ids::PROVISIONING_INTERFACE,
                format!("`{name}` has {}/{len}, the kit says {want}", net.address),
                "align `prefixLength` with the interface",
            ),
            Some(_) if i.state == "DOWN" => Check::warn(
                ids::PROVISIONING_INTERFACE,
                format!("`{name}` carries {want} but is down"),
                format!("`ip link set {name} up`"),
            ),
            Some(_) => Check::ok(
                ids::PROVISIONING_INTERFACE,
                format!("`{name}` carries {want} ({})", i.state.to_lowercase()),
            ),
        },
    };
    check.on(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: time::Duration = time::Duration::days(1);

    #[test]
    fn thresholds() {
        assert_eq!(disk("/w", 4 * GIB).status, CheckStatus::Fail);
        assert_eq!(disk("/w", 10 * GIB).status, CheckStatus::Warn);
        let ok = disk("/w", 50 * GIB);
        assert_eq!((ok.status, ok.hint), (CheckStatus::Ok, None));
        assert_eq!(ok.detail, "50.0 GiB free in /w");
        assert_eq!(memory(GIB / 2, 8 * GIB, false).status, CheckStatus::Fail);
        assert_eq!(memory(3 * GIB, 8 * GIB, false).status, CheckStatus::Ok);
        let local = memory(3 * GIB, 8 * GIB, true);
        assert_eq!(local.status, CheckStatus::Warn);
        assert!(local.hint.unwrap().contains("Day-0 host"));
        assert_eq!(bytes(512 << 20), "512 MiB");
    }

    #[test]
    fn parsing() {
        let mi = "MemTotal:        8000000 kB\nMemFree:  10 kB\nMemAvailable:    2000000 kB\n";
        assert_eq!(parse_meminfo(mi), Some((2_048_000_000, 8_192_000_000)));
        assert_eq!(parse_meminfo("MemTotal: 1 kB\n"), None);
        let df = "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 100 40 60 40% /\n";
        assert_eq!(parse_df(df), Some(60 * 1024));
        assert_eq!(parse_df("garbage"), None);
        assert_eq!(
            parse_epoch("1700000000.250000000\n"),
            Some(1_700_000_000.25)
        );
        assert_eq!(parse_epoch("1700000000\n"), Some(1_700_000_000.0));
        assert_eq!(parse_epoch("1700000000.N"), Some(1_700_000_000.0));
        assert_eq!(parse_epoch("nope"), None);
        let ip = r#"[{"ifname":"br0","operstate":"UP","addr_info":[{"family":"inet","local":"172.30.61.1","prefixlen":24},{"family":"inet6","local":"fe80::1","prefixlen":64}]}]"#;
        let i = parse_ip_addr(ip).unwrap();
        assert_eq!(i.state, "UP");
        assert_eq!(i.addresses.len(), 2);
        assert_eq!(parse_ip_addr("[]"), None);
    }

    #[test]
    fn certificate_expiry() {
        let now = OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap();
        let c = certificate("ca", now - DAY, now + 400 * DAY, now);
        assert_eq!(
            (c.status, c.target.as_deref()),
            (CheckStatus::Ok, Some("ca"))
        );
        assert_eq!(
            certificate("r", now - DAY, now + 10 * DAY, now).status,
            CheckStatus::Warn
        );
        let expired = certificate("r", now - 9 * DAY, now - DAY, now);
        assert_eq!(expired.status, CheckStatus::Fail);
        assert!(expired.detail.starts_with("expired on"));
        let future = certificate("r", now + DAY, now + 9 * DAY, now);
        assert!(future.detail.starts_with("not valid before"));
    }

    #[test]
    fn clock_skew() {
        assert!((skew_secs(105.0, 100.0, 102.0) - 4.0).abs() < 1e-9);
        assert_eq!(time_skew("n", 0.4).status, CheckStatus::Ok);
        assert_eq!(time_skew("n", -5.0).status, CheckStatus::Warn);
        let f = time_skew("n", 120.0);
        assert_eq!(f.status, CheckStatus::Fail);
        assert_eq!(f.detail, "+120.0s against the Day-0 host");
    }

    fn net(start: &str, end: &str) -> ProvisioningNetwork {
        ProvisioningNetwork {
            interface: "br0".into(),
            address: "172.30.61.1".parse().unwrap(),
            range_start: start.parse().unwrap(),
            range_end: end.parse().unwrap(),
            gateway: None,
            prefix_length: None,
        }
    }

    #[test]
    fn provisioning_network() {
        assert_eq!(
            dhcp_range(&net("172.30.61.100", "172.30.61.199")).status,
            CheckStatus::Ok
        );
        for (s, e) in [
            ("172.30.61.199", "172.30.61.100"),
            ("172.30.61.100", "172.30.62.10"),
            ("172.30.61.1", "172.30.61.50"),
        ] {
            assert_eq!(dhcp_range(&net(s, e)).status, CheckStatus::Fail, "{s}-{e}");
        }
        let n = net("172.30.61.100", "172.30.61.199");
        let a: IpAddr = "172.30.61.1".parse().unwrap();
        let up = |addresses| Interface {
            state: "UP".into(),
            addresses,
        };
        assert_eq!(interface(&n, None).status, CheckStatus::Fail);
        assert_eq!(interface(&n, Some(&up(vec![]))).status, CheckStatus::Fail);
        assert_eq!(
            interface(&n, Some(&up(vec![(a, 16)]))).status,
            CheckStatus::Warn
        );
        let ok = interface(&n, Some(&up(vec![(a, 24)])));
        assert_eq!(ok.status, CheckStatus::Ok);
        assert_eq!(ok.detail, "`br0` carries 172.30.61.1/24 (up)");
    }

    #[test]
    fn report_summary_and_json() {
        let r = DoctorReport::new(
            Some("k".into()),
            vec![
                Check::ok(ids::HOST_RUNTIME, "docker 28"),
                Check::fail(ids::NODE_SSH, "unknown host key", "pin it").on("n1"),
            ],
        );
        assert!(r.failed());
        assert_eq!(
            r.summary,
            Summary {
                ok: 1,
                warn: 0,
                fail: 1
            }
        );
        assert_eq!(
            serde_json::to_value(&r).unwrap(),
            serde_json::json!({
                "kit": "k",
                "checks": [
                    {"id": "host.runtime", "status": "ok", "detail": "docker 28"},
                    {"id": "node.ssh", "target": "n1", "status": "fail",
                     "detail": "unknown host key", "hint": "pin it"},
                ],
                "summary": {"ok": 1, "warn": 0, "fail": 1},
            })
        );
    }
}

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
    pub const PKI_CA: &str = "pki.ca";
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
    pub const HOST_CPU: &str = "host.cpu";
    pub const HOST_PORTS: &str = "host.ports";
    pub const NODE_JUMP: &str = "node.jump";
    pub const NODE_SWAP: &str = "node.swap";
    pub const NODE_PREREQ: &str = "node.prereq";
    pub const NODE_KVM: &str = "node.kvm";
    pub const NODE_IOMMU: &str = "node.iommu";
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

/// `pki.ca` for the workspace CA or the cluster issuer (`name`): its path
/// length and expiry. `issuer_missing`: cert-manager is selected but no
/// intermediate exists or is given, so the CA must be able to sign one.
pub(crate) fn ca_limits(
    name: &str,
    path_len: Option<u32>,
    not_after: OffsetDateTime,
    issuer_missing: bool,
    now: OffsetDateTime,
) -> Check {
    let days = (not_after - now).whole_days();
    let len = path_len.map_or_else(|| "unlimited".to_owned(), |n| n.to_string());
    let summary = format!(
        "path length {len}, expires {} ({days} days)",
        not_after.date()
    );
    let check = if now >= not_after {
        Check::fail(
            ids::PKI_CA,
            summary,
            "`kiti pki rotate --ca` replaces the CA (`kiti service deploy` reissues the issuer)",
        )
    } else if issuer_missing && path_len == Some(0) {
        Check::warn(
            ids::PKI_CA,
            format!("{summary}: cannot sign cert-manager's `kiti-ca` intermediate"),
            "give an intermediate your organisation issued in `spec.host.pki.issuer`, or \
             replace the CA with `kiti pki rotate --ca`",
        )
    } else if days < CERT_WARN_DAYS {
        Check::warn(
            ids::PKI_CA,
            summary,
            "plan a rotation: `kiti pki rotate --ca`",
        )
    } else {
        Check::ok(ids::PKI_CA, summary)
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
            None => Check::warn(
                ids::PROVISIONING_INTERFACE,
                format!("`{name}` does not carry {}", net.address),
                format!(
                    "kiti adds {want} when Ironic starts and removes it when Ironic stops; to keep it, `ip addr add {want} dev {name}` persistently"
                ),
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

/// Host CPUs: Kubernetes components want two or more.
pub(crate) fn cpu(count: usize, arch: &str) -> Check {
    let supported = matches!(arch, "x86_64" | "aarch64");
    let detail = format!("{count} CPU(s), {arch}");
    if !supported {
        Check::fail(
            ids::HOST_CPU,
            detail,
            "kiti runs on x86_64 and aarch64 hosts",
        )
    } else if count < 2 {
        Check::warn(
            ids::HOST_CPU,
            detail,
            "give the Day-0 host at least 2 CPUs (local clusters and Ironic are slow below)",
        )
    } else {
        Check::ok(ids::HOST_CPU, detail)
    }
}

/// Local ports in state LISTEN (TCP) or bound (UDP), from the text of
/// `/proc/net/{tcp,tcp6}` (`udp = false`) or `/proc/net/{udp,udp6}`.
pub(crate) fn bound_ports(proc_net: &str, udp: bool) -> std::collections::BTreeSet<u16> {
    proc_net
        .lines()
        .skip(1)
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let local = f.nth(1)?;
            let state = f.nth(1)?;
            // 0A: TCP_LISTEN; 07: TCP_CLOSE, which an unconnected UDP socket reports.
            if state != if udp { "07" } else { "0A" } {
                return None;
            }
            u16::from_str_radix(local.rsplit_once(':')?.1, 16).ok()
        })
        .collect()
}

/// A port kiti needs on the Day-0 host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WantedPort {
    pub port: u16,
    pub udp: bool,
    /// `Ironic API`, `DHCP`, `KIND host port`, …
    pub what: &'static str,
}

/// One check per port: free, held by kiti's own service (`ours`), or in
/// use by something else.
pub(crate) fn ports(
    wanted: &[WantedPort],
    tcp: &std::collections::BTreeSet<u16>,
    udp: &std::collections::BTreeSet<u16>,
    ours: Option<&str>,
) -> Vec<Check> {
    wanted
        .iter()
        .map(|w| {
            let proto = if w.udp { "udp" } else { "tcp" };
            let target = format!("{}/{proto}", w.port);
            let taken = if w.udp { udp } else { tcp }.contains(&w.port);
            let c = match (taken, ours) {
                (false, _) => Check::ok(ids::HOST_PORTS, format!("{}: free", w.what)),
                (true, Some(o)) => Check::ok(ids::HOST_PORTS, format!("{}: held by {o}", w.what)),
                (true, None) => Check::fail(
                    ids::HOST_PORTS,
                    format!("{}: in use by another process", w.what),
                    "stop that process (`ss -lntup` names it) or change the kit",
                ),
            };
            c.on(target)
        })
        .collect()
}

/// Active swap (`/proc/swaps`) on a node of a provider whose kubelet
/// refuses or mishandles it. `tolerated` when the kit turns it off or
/// lets the kubelet run with it.
pub(crate) fn swap(node: &str, proc_swaps: &str, provider: &str, tolerated: bool) -> Check {
    let devices: Vec<&str> = proc_swaps
        .lines()
        .skip(1)
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    let c = if devices.is_empty() {
        Check::ok(ids::NODE_SWAP, "no swap")
    } else if tolerated {
        Check::ok(
            ids::NODE_SWAP,
            format!("swap on {} (the kit handles it)", devices.join(", ")),
        )
    } else {
        let hint = if provider == "kubeadm" {
            "set `spec.cluster.disableSwap: true`, or `kubelet: {failSwapOn: false}` with `ignorePreflightErrors: [Swap]`"
        } else {
            "turn swap off on the node: the kubelet's memory accounting assumes none"
        };
        Check::warn(
            ids::NODE_SWAP,
            format!("swap on {}", devices.join(", ")),
            hint,
        )
    };
    c.on(node)
}

/// Commands (`any of` groups) and kernel modules a provider needs on its
/// nodes.
pub(crate) fn prerequisites(
    provider: &str,
) -> (&'static [&'static [&'static str]], &'static [&'static str]) {
    match provider {
        "kubeadm" => (
            &[
                &["iptables", "nft"],
                &["conntrack"],
                &["socat"],
                &["ip"],
                &["mount"],
            ],
            &["overlay", "br_netfilter"],
        ),
        // RKE2 ships its own iptables, conntrack and socat.
        _ => (&[&["mount"]], &["overlay", "br_netfilter"]),
    }
}

/// Grade the output of the prerequisite probe: one `missing-cmd:<name>`
/// or `missing-mod:<name>` line per missing item.
pub(crate) fn prereq(node: &str, probe_out: &str) -> Check {
    let missing: Vec<String> = probe_out
        .lines()
        .filter_map(|l| {
            l.strip_prefix("missing-cmd:")
                .map(|c| format!("command `{}`", c.replace(' ', "` or `")))
                .or_else(|| {
                    l.strip_prefix("missing-mod:")
                        .map(|m| format!("kernel module `{m}`"))
                })
        })
        .collect();
    let c = if missing.is_empty() {
        Check::ok(ids::NODE_PREREQ, "commands and kernel modules present")
    } else {
        Check::fail(
            ids::NODE_PREREQ,
            format!("missing {}", missing.join(", ")),
            "install them in the node image (packages iptables/nftables, conntrack, socat; kernel modules)",
        )
    };
    c.on(node)
}

/// Shell probe printing what [`kvm`] grades: `kvm` (the device exists),
/// `cpu` (the CPU has VT-x/AMD-V, no device) or `none`.
pub(crate) const KVM_SCRIPT: &str = r"if [ -c /dev/kvm ]; then echo kvm
elif grep -qwE 'vmx|svm' /proc/cpuinfo 2>/dev/null; then echo cpu
else echo none; fi";

/// Hardware virtualization for `KubeVirt`, from [`KVM_SCRIPT`]'s answer.
pub(crate) fn kvm(target: &str, probe: &str) -> Check {
    let c = match probe.trim() {
        "kvm" => Check::ok(
            ids::NODE_KVM,
            "/dev/kvm present: KubeVirt runs VMs with KVM",
        ),
        "cpu" => Check::warn(
            ids::NODE_KVM,
            "the CPU supports virtualization but there is no /dev/kvm",
            "load the KVM module (`modprobe kvm_intel` or `kvm_amd`); KubeVirt otherwise only runs VMs with software emulation (`useEmulation`)",
        ),
        _ => Check::warn(
            ids::NODE_KVM,
            "no hardware virtualization (no /dev/kvm, no vmx/svm CPU flag)",
            "enable VT-x/AMD-V in the firmware (or nested virtualization on a VM node); KubeVirt otherwise needs `useEmulation` (slow)",
        ),
    };
    c.on(target)
}

/// Shell probe for [`iommu`]: the number of IOMMU groups, then the
/// kernel command line.
pub(crate) const IOMMU_SCRIPT: &str =
    r"ls /sys/kernel/iommu_groups 2>/dev/null | wc -l; cat /proc/cmdline";

/// IOMMU for SR-IOV `vfio-pci` policies, from [`IOMMU_SCRIPT`]'s output.
pub(crate) fn iommu(node: &str, probe: &str) -> Check {
    let mut lines = probe.lines();
    let groups: usize = lines
        .next()
        .and_then(|l| l.trim().parse().ok())
        .unwrap_or(0);
    let cmdline = lines.next().unwrap_or_default();
    let c = if groups > 0 {
        Check::ok(ids::NODE_IOMMU, format!("IOMMU on ({groups} groups)"))
    } else {
        let args = ["intel_iommu=on", "amd_iommu=on"];
        let asked = args
            .iter()
            .any(|a| cmdline.split_whitespace().any(|w| w == *a));
        let (detail, hint) = if asked {
            (
                "no IOMMU groups although the kernel was asked for an IOMMU",
                "enable VT-d/AMD-Vi in the firmware (a VM node needs a virtual IOMMU, e.g. QEMU `-device intel-iommu`)",
            )
        } else {
            (
                "IOMMU off: SR-IOV `vfio-pci` VFs cannot be handed to pods",
                "enable VT-d/AMD-Vi in the firmware and boot with `intel_iommu=on iommu=pt` (or `amd_iommu=on`); nodes kiti installs take them in `spec.os.kernelArgs`",
            )
        };
        Check::fail(ids::NODE_IOMMU, detail, hint)
    };
    c.on(node)
}

/// Shell probe printing what [`prereq`] grades. Constant text: the
/// groups and modules come as positional arguments (`--` separates).
pub(crate) const PREREQ_SCRIPT: &str = r#"mods=0
for a in "$@"; do
  if [ "$a" = -- ]; then mods=1; continue; fi
  if [ $mods = 1 ]; then
    [ -d "/sys/module/$a" ] || modprobe -n -q -- "$a" 2>/dev/null || echo "missing-mod:$a"
  else
    found=0
    for c in $(echo "$a" | tr , ' '); do command -v "$c" >/dev/null 2>&1 && found=1; done
    [ $found = 1 ] || echo "missing-cmd:$(echo "$a" | tr , ' ')"
  fi
done"#;

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: time::Duration = time::Duration::days(1);

    #[test]
    fn virtualization_and_iommu() {
        assert_eq!(kvm("n1", "kvm\n").status, CheckStatus::Ok);
        let c = kvm("n1", "cpu");
        assert_eq!(c.status, CheckStatus::Warn);
        assert!(c.hint.unwrap().contains("modprobe"));
        let c = kvm("host", "none\n");
        assert_eq!(
            (c.status, c.target.as_deref()),
            (CheckStatus::Warn, Some("host"))
        );
        assert_eq!(iommu("n1", "12\nBOOT_IMAGE=x ro\n").status, CheckStatus::Ok);
        let c = iommu("n1", "0\nBOOT_IMAGE=x ro\n");
        assert_eq!(c.status, CheckStatus::Fail);
        assert!(c.hint.as_deref().unwrap().contains("intel_iommu=on"));
        let c = iommu("n1", "0\nBOOT_IMAGE=x intel_iommu=on\n");
        assert!(c.detail.contains("asked"));
        assert!(c.hint.as_deref().unwrap().contains("virtual IOMMU"));
        assert_eq!(iommu("n1", "").status, CheckStatus::Fail);
    }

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
    fn ca_path_length_and_expiry() {
        let now = OffsetDateTime::now_utc();
        let c = ca_limits("ca", Some(1), now + 400 * DAY, true, now);
        assert_eq!((c.id, c.status), (ids::PKI_CA, CheckStatus::Ok));
        assert!(c.detail.contains("path length 1"), "{}", c.detail);
        let c = ca_limits("ca", None, now + 400 * DAY, false, now);
        assert!(c.detail.contains("path length unlimited"), "{}", c.detail);
        // Path length 0 matters only when an intermediate must be issued.
        assert_eq!(
            ca_limits("ca", Some(0), now + 400 * DAY, true, now).status,
            CheckStatus::Warn
        );
        assert_eq!(
            ca_limits("ca", Some(0), now + 400 * DAY, false, now).status,
            CheckStatus::Ok
        );
        assert_eq!(
            ca_limits("ca", Some(1), now + 10 * DAY, false, now).status,
            CheckStatus::Warn
        );
        assert_eq!(
            ca_limits("cluster-issuer", Some(0), now - DAY, false, now).status,
            CheckStatus::Fail
        );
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
            ironic_api_port: None,
            ironic_http_port: None,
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
        assert_eq!(interface(&n, Some(&up(vec![]))).status, CheckStatus::Warn);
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

    #[test]
    fn cpu_counts() {
        assert_eq!(cpu(4, "x86_64").status, CheckStatus::Ok);
        assert_eq!(cpu(1, "aarch64").status, CheckStatus::Warn);
        assert_eq!(cpu(8, "riscv64").status, CheckStatus::Fail);
    }

    #[test]
    fn proc_net_ports() {
        let tcp = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   \
                   0: 00000000:18F1 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 1\n   \
                   1: 0100007F:1824 0100007F:D2C4 01 00000000:00000000 00:00000000 00000000     0        0 2\n";
        assert_eq!(
            bound_ports(tcp, false).into_iter().collect::<Vec<_>>(),
            [6385]
        );
        let udp = "  sl  local_address rem_address   st\n  1: 00000000:0043 00000000:0000 07 0\n";
        assert_eq!(bound_ports(udp, true).into_iter().collect::<Vec<_>>(), [67]);
        let want = [
            WantedPort {
                port: 6385,
                udp: false,
                what: "Ironic API",
            },
            WantedPort {
                port: 69,
                udp: true,
                what: "TFTP",
            },
        ];
        let (t, u) = (bound_ports(tcp, false), bound_ports(udp, true));
        let c = ports(&want, &t, &u, None);
        assert_eq!(c[0].status, CheckStatus::Fail);
        assert_eq!(c[0].target.as_deref(), Some("6385/tcp"));
        assert_eq!(c[1].status, CheckStatus::Ok);
        let c = ports(&want, &t, &u, Some("kiti's Ironic"));
        assert_eq!(c[0].status, CheckStatus::Ok);
        assert!(c[0].detail.contains("kiti's Ironic"));
    }

    #[test]
    fn swap_and_prerequisites() {
        let header = "Filename Type Size Used Priority\n";
        assert_eq!(swap("n", header, "kubeadm", false).status, CheckStatus::Ok);
        let on = format!("{header}/swap.img file 1 0 -2\n");
        let c = swap("n", &on, "kubeadm", false);
        assert_eq!(c.status, CheckStatus::Warn);
        assert!(c.hint.unwrap().contains("disableSwap"));
        assert_eq!(swap("n", &on, "kubeadm", true).status, CheckStatus::Ok);
        assert_eq!(swap("n", &on, "rke2", false).status, CheckStatus::Warn);

        assert_eq!(prereq("n", "").status, CheckStatus::Ok);
        let c = prereq("n", "missing-cmd:iptables nft\nmissing-mod:br_netfilter\n");
        assert_eq!(c.status, CheckStatus::Fail);
        assert!(c.detail.contains("`iptables` or `nft`"), "{}", c.detail);
        assert!(c.detail.contains("kernel module `br_netfilter`"));
        let (cmds, mods) = prerequisites("kubeadm");
        assert!(cmds.iter().any(|g| g.contains(&"conntrack")));
        assert!(mods.contains(&"br_netfilter"));
    }

    #[test]
    fn prereq_script_runs() {
        let out = std::process::Command::new("sh")
            .args([
                "-c",
                PREREQ_SCRIPT,
                "sh",
                "sh",
                "no-such-cmd-kiti,also-not",
                "--",
                "no_such_module_kiti",
            ])
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(
            text,
            "missing-cmd:no-such-cmd-kiti also-not\nmissing-mod:no_such_module_kiti\n"
        );
    }
}

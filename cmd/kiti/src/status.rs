// SPDX-License-Identifier: Apache-2.0
use std::fmt::Write as _;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use kiti_config::Loader;
use kiti_doctor::StatusReport;

use crate::cli::{KitArg, Output};

pub(crate) async fn run(arg: &KitArg, output: Output) -> miette::Result<ExitCode> {
    // Status must describe a kit that no longer validates too: load only.
    let loaded = Loader::new().load(&arg.file)?;
    let report = Box::pin(kiti_doctor::status(&loaded)).await;
    match output {
        // Errors in the report quote the registry, the cluster or the
        // BMCs: redact.
        Output::Json => println!("{}", crate::redacted_json(&report)?),
        Output::Text => {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            print!("{}", kiti_core::redact::redact(&render(&report, now)));
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// `secs` ago, coarsely.
fn ago(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs}s ago"),
        60..3600 => format!("{}m ago", secs / 60),
        3600..86_400 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

/// A titled block: the title in the first column of its first line.
fn section(out: &mut String, title: &str, lines: &[String]) {
    for (i, l) in lines.iter().enumerate() {
        let t = if i == 0 { title } else { "" };
        let _ = writeln!(out, "{t:<10}{l}");
    }
}

pub(crate) fn render(report: &StatusReport, now: u64) -> String {
    let mut out = format!("kit {}\n", report.kit);

    let day0 = &report.day0;
    let mut lines = vec![format!(
        "workspace {} ({})",
        day0.workspace.display(),
        if day0.initialized {
            "initialized"
        } else {
            "not initialized"
        }
    )];
    if let Some(reg) = &day0.registry {
        let mut l = format!("registry {} {}", reg.backend, reg.address);
        if let (Some(c), Some(st)) = (&reg.container, &reg.state) {
            let _ = write!(l, ", {c}: {st}");
        }
        match reg.healthy {
            Some(true) => l.push_str(", healthy"),
            Some(false) => l.push_str(", NOT answering"),
            None => {}
        }
        if let Some(b) = reg.storage_bytes {
            let _ = write!(l, ", {} stored", kiti_doctor::bytes(b));
        }
        lines.push(l);
        if let Some(e) = &reg.error {
            lines.push(format!("  error: {e}"));
        }
    }
    if !day0.certificates.is_empty() {
        let certs: Vec<String> = day0
            .certificates
            .iter()
            .map(|c| {
                if c.days_left < 0 {
                    format!("{} EXPIRED", c.name)
                } else {
                    format!("{} {}d", c.name, c.days_left)
                }
            })
            .collect();
        lines.push(format!("certificates {}", certs.join(", ")));
    }
    section(&mut out, "day-0", &lines);

    if let Some(os) = &report.os {
        let nodes: Vec<String> = os
            .nodes
            .iter()
            .map(|n| {
                format!(
                    "{} {}",
                    n.name,
                    if n.provisioned {
                        "provisioned"
                    } else {
                        "not provisioned"
                    }
                )
            })
            .collect();
        section(
            &mut out,
            "os",
            &[format!("{}: {}", os.provider, nodes.join(", "))],
        );
    }

    let cluster = &report.cluster;
    let mut lines = Vec::new();
    if cluster.kubeconfig.is_none() {
        lines.push(format!("{}: no cluster (no kubeconfig)", cluster.provider));
    } else if !cluster.reachable {
        lines.push(format!(
            "{}: API not reachable: {}",
            cluster.provider,
            cluster.error.as_deref().unwrap_or("unknown error")
        ));
    } else {
        let ready = cluster.nodes.iter().filter(|n| n.ready).count();
        lines.push(format!(
            "{} {}: {ready}/{} nodes ready",
            cluster.provider,
            cluster.version.as_deref().unwrap_or("?"),
            cluster.nodes.len()
        ));
        let w = cluster
            .nodes
            .iter()
            .map(|n| n.name.len())
            .max()
            .unwrap_or(0);
        for n in &cluster.nodes {
            let roles = if n.roles.is_empty() {
                "-".to_owned()
            } else {
                n.roles.join(",")
            };
            let state = if n.ready { "Ready" } else { "NotReady" };
            let mut l = format!("  {:<w$}  {state:<8}  {roles}  {}", n.name, n.version);
            if let Some(why) = &n.reason {
                let _ = write!(l, "  ({why})");
            }
            lines.push(l);
        }
    }
    section(&mut out, "cluster", &lines);

    if let Some(capi) = &report.capi {
        let mut lines = vec![format!(
            "management cluster: {}",
            if capi.management { "present" } else { "absent" }
        )];
        if let Some(e) = &capi.error {
            lines.push(format!("  error: {e}"));
        }
        for h in &capi.hosts {
            let mut l = format!("  BareMetalHost {}: {}", h.name, h.state);
            if let Some(o) = &h.operational_status {
                let _ = write!(l, " ({o})");
            }
            if let Some(p) = h.powered_on {
                let _ = write!(l, ", power {}", if p { "on" } else { "off" });
            }
            if let Some(e) = &h.error {
                let _ = write!(l, ", error after {} attempts: {e}", h.error_count);
            }
            lines.push(l);
        }
        for m in &capi.machines {
            let mut l = format!("  Machine {}: {}", m.name, m.phase);
            if let Some(n) = &m.node {
                let _ = write!(l, ", node {n}");
            }
            l.push_str(if m.ready { ", ready" } else { ", not ready" });
            if let Some(why) = &m.reason {
                let _ = write!(l, " ({why})");
            }
            lines.push(l);
        }
        section(&mut out, "capi", &lines);
    }

    if let Some(svc) = &report.services {
        let mut lines = Vec::new();
        if let Some(e) = &svc.error {
            lines.push(format!("error: {e}"));
        }
        for set in &svc.sets {
            let mut l = set.name.clone();
            if let Some(v) = &set.version {
                let _ = write!(l, " {v}");
            }
            if let Some(want) = &set.expected_version
                && set.version.as_ref().is_some_and(|v| v != want)
            {
                let _ = write!(l, " (kit selects {want})");
            }
            let _ = write!(
                l,
                ": {} ({} objects)",
                if set.ready { "ready" } else { "NOT ready" },
                set.objects
            );
            lines.push(l);
            for p in &set.pending {
                lines.push(format!("  {p}"));
            }
        }
        if !svc.missing.is_empty() {
            lines.push(format!("missing: {}", svc.missing.join(", ")));
        }
        if !svc.extra.is_empty() {
            lines.push(format!("extra: {}", svc.extra.join(", ")));
        }
        if lines.is_empty() {
            lines.push("none deployed".into());
        }
        section(&mut out, "services", &lines);
    }

    if !report.workflows.is_empty() {
        let lines: Vec<String> = report
            .workflows
            .iter()
            .map(|w| {
                if let Some(e) = &w.error {
                    return format!("{}: unreadable state ({e})", w.name);
                }
                let failed: Vec<&str> = w
                    .steps
                    .iter()
                    .filter(|s| !s.ok)
                    .map(|s| s.name.as_str())
                    .collect();
                let when = w
                    .finished_at
                    .map(|t| format!(", last {}", ago(now.saturating_sub(t))))
                    .unwrap_or_default();
                if failed.is_empty() && w.unfinished {
                    format!(
                        "{}: unfinished (interrupted or still running), {} steps{when}",
                        w.name,
                        w.steps.len()
                    )
                } else if failed.is_empty() {
                    format!("{}: ok, {} steps{when}", w.name, w.steps.len())
                } else {
                    format!(
                        "{}: FAILED ({}), {} steps{when}",
                        w.name,
                        failed.join(", "),
                        w.steps.len()
                    )
                }
            })
            .collect();
        section(&mut out, "workflows", &lines);
    }
    out
}

#[cfg(test)]
mod tests {
    use kiti_doctor::{
        CertificateStatus, ClusterStatus, Day0Status, NodeStatus, RegistryStatus, ServicesStatus,
        SetKind, SetStatus, StatusReport, WorkflowStatus, WorkflowStepStatus,
    };

    fn node(name: &str, ready: bool, roles: &[&str]) -> NodeStatus {
        NodeStatus {
            name: name.into(),
            ready,
            roles: roles.iter().map(|r| (*r).to_owned()).collect(),
            version: "v1.34.0".into(),
            reason: (!ready).then(|| "KubeletNotReady".into()),
        }
    }

    fn step(name: &str, ok: bool, at: u64) -> WorkflowStepStatus {
        WorkflowStepStatus {
            name: name.into(),
            plugin: "p".into(),
            ok,
            finished_at: at,
        }
    }

    fn fixture() -> StatusReport {
        StatusReport {
            kit: "lab".into(),
            day0: Day0Status {
                workspace: "/w".into(),
                initialized: true,
                registry: Some(RegistryStatus {
                    backend: "zot".into(),
                    address: "10.0.0.1:9401".into(),
                    container: Some("kiti-registry-1".into()),
                    state: Some("running".into()),
                    healthy: Some(true),
                    storage_bytes: Some(1 << 30),
                    error: None,
                }),
                certificates: vec![
                    CertificateStatus {
                        name: "ca".into(),
                        not_after: "2035-01-01T00:00:00Z".into(),
                        days_left: 3000,
                    },
                    CertificateStatus {
                        name: "registry".into(),
                        not_after: "2020-01-01T00:00:00Z".into(),
                        days_left: -3,
                    },
                ],
            },
            os: None,
            cluster: ClusterStatus {
                provider: "kind".into(),
                kubeconfig: Some("/w/.kiti/run/kubeconfig".into()),
                reachable: true,
                version: Some("v1.34.0".into()),
                nodes: vec![node("a", true, &["control-plane"]), node("b", false, &[])],
                error: None,
            },
            capi: None,
            services: Some(ServicesStatus {
                sets: vec![SetStatus {
                    name: "svc-metrics-server".into(),
                    kind: SetKind::Service,
                    version: Some("3.13.0".into()),
                    expected_version: Some("3.14.0".into()),
                    objects: 9,
                    ready: false,
                    pending: vec!["Deployment kube-system/metrics-server: 0 of 1 updated".into()],
                }],
                missing: vec!["svc-ingress-nginx".into()],
                extra: Vec::new(),
                error: None,
            }),
            workflows: vec![WorkflowStatus {
                name: "kind".into(),
                finished_at: Some(900),
                ok: false,
                unfinished: false,
                steps: vec![step("init", true, 800), step("build", false, 900)],
                error: None,
            }],
        }
    }

    #[test]
    fn ages() {
        assert_eq!(super::ago(5), "5s ago");
        assert_eq!(super::ago(7200), "2h ago");
        assert_eq!(super::ago(200_000), "2d ago");
    }

    #[test]
    fn text() {
        let r = fixture();
        let text = super::render(&r, 1_000);
        assert_eq!(
            text,
            "kit lab\n\
             day-0     workspace /w (initialized)\n\
             \x20         registry zot 10.0.0.1:9401, kiti-registry-1: running, healthy, 1.0 GiB stored\n\
             \x20         certificates ca 3000d, registry EXPIRED\n\
             cluster   kind v1.34.0: 1/2 nodes ready\n\
             \x20           a  Ready     control-plane  v1.34.0\n\
             \x20           b  NotReady  -  v1.34.0  (KubeletNotReady)\n\
             services  svc-metrics-server 3.13.0 (kit selects 3.14.0): NOT ready (9 objects)\n\
             \x20           Deployment kube-system/metrics-server: 0 of 1 updated\n\
             \x20         missing: svc-ingress-nginx\n\
             workflows kind: FAILED (build), 2 steps, last 1m ago\n"
        );
    }
}

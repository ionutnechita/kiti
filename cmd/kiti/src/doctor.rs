// SPDX-License-Identifier: Apache-2.0
use std::fmt::Write as _;
use std::path::Path;
use std::process::ExitCode;

use kiti_doctor::{CheckStatus, DoctorReport};
use miette::IntoDiagnostic;

use crate::cli::Output;

/// Exit code when a check failed.
const EXIT_CHECK_FAILED: u8 = 1;

pub(crate) async fn run(kit: Option<&Path>, output: Output) -> miette::Result<ExitCode> {
    let cwd = std::env::current_dir().into_diagnostic()?;
    let report = kiti_doctor::run(kit, &cwd).await;
    match output {
        // Check details can quote command output: redact.
        Output::Json => println!("{}", crate::redacted_json(&report)?),
        Output::Text => print!("{}", kiti_core::redact::redact(&render(&report))),
    }
    Ok(if report.failed() {
        ExitCode::from(EXIT_CHECK_FAILED)
    } else {
        ExitCode::SUCCESS
    })
}

pub(crate) fn render(r: &DoctorReport) -> String {
    let mut s = String::new();
    match &r.kit {
        Some(k) => {
            let _ = writeln!(s, "kit {k}");
        }
        None => s.push_str("host only (pass -k KIT to check a kit)\n"),
    }
    let label = |c: &kiti_doctor::Check| match &c.target {
        Some(t) => format!("{} [{t}]", c.id),
        None => c.id.to_owned(),
    };
    let w = r.checks.iter().map(|c| label(c).len()).max().unwrap_or(0);
    for c in &r.checks {
        let status = match c.status {
            CheckStatus::Ok => "ok",
            CheckStatus::Warn => "warn",
            CheckStatus::Fail => "FAIL",
        };
        let _ = writeln!(s, "{status:<4}  {:<w$}  {}", label(c), c.detail);
        if let Some(h) = &c.hint {
            let _ = writeln!(s, "{:<4}  {:<w$}  hint: {h}", "", "");
        }
    }
    let m = &r.summary;
    let _ = writeln!(s, "{} ok, {} warnings, {} failed", m.ok, m.warn, m.fail);
    s
}

#[cfg(test)]
mod tests {
    use kiti_doctor::{Check, DoctorReport, ids};

    #[test]
    fn text() {
        let r = DoctorReport::new(
            Some("lab".into()),
            vec![
                Check::ok(ids::HOST_RUNTIME, "docker 28.1"),
                Check::fail(ids::NODE_SSH, "unknown host key SHA256:x", "pin it").on("n1"),
            ],
        );
        assert_eq!(
            super::render(&r),
            "kit lab\n\
             ok    host.runtime   docker 28.1\n\
             FAIL  node.ssh [n1]  unknown host key SHA256:x\n\
             \x20                    hint: pin it\n\
             1 ok, 0 warnings, 1 failed\n"
        );
        let host = super::render(&DoctorReport::new(None, Vec::new()));
        assert!(host.starts_with("host only"));
    }
}

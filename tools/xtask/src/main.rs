// SPDX-License-Identifier: Apache-2.0
//! `cargo xtask <task>` — repository maintenance.
//!
//! - `schema [--check]`: (re)generate `data/schemas/*.json` from the models;
//!   `--check` fails if the committed files are stale (used in CI).
//! - `codes [--check]`: (re)generate the error-code reference
//!   `doc/errors.md` from the crates' diagnostics.
//! - `nodes up --dir DIR [--count N]` / `nodes down`: systemd containers
//!   reachable over SSH, standing in for VMs in multi-node tests.
//! - `bmc up --dir DIR [--count N]` / `bmc down`: empty network-booting
//!   machines behind Redfish BMCs (bare-metal provisioning tests).

mod bmc;
mod codes;
mod nodes;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("schema") => schema(args.iter().any(|a| a == "--check")),
        Some("codes") => codes::main(args.iter().any(|a| a == "--check")),
        Some("nodes") => nodes::main(&args[1..]),
        Some("bmc") => bmc::main(&args[1..]),
        _ => Err(
            "usage: cargo xtask schema [--check] | codes [--check] | nodes up|down | bmc up|down"
                .to_owned(),
        ),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: {e}");
            ExitCode::FAILURE
        }
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn schema(check: bool) -> Result<(), String> {
    let schemas = [
        ("kit.v1alpha1.schema.json", kiti_api::kit_schema()),
        ("executor.v1alpha1.schema.json", kiti_api::executor_schema()),
        ("workflow.v1alpha1.schema.json", kiti_api::workflow_schema()),
        ("catalog.v1alpha1.schema.json", kiti_api::catalog_schema()),
    ];
    for (file, schema) in schemas {
        let path = root().join("data/schemas").join(file);
        let mut want = serde_json::to_string_pretty(&schema).map_err(|e| e.to_string())?;
        want.push('\n');
        if check {
            let have = std::fs::read_to_string(&path).unwrap_or_default();
            if have != want {
                return Err(format!(
                    "{} is stale; run `cargo xtask schema`",
                    path.display()
                ));
            }
            continue;
        }
        std::fs::write(&path, want).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("wrote {}", path.display());
    }
    Ok(())
}

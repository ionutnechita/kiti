// SPDX-License-Identifier: Apache-2.0
//! End-to-end tests of the `kiti` binary.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn kiti(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kiti"))
        .args(args)
        .output()
        .unwrap()
}

fn kit(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../data/kits")
        .join(name)
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn validates_shipped_kit() {
    let o = kiti(&["kit", "validate", kit("kind.yaml").to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(
        stdout(&o).starts_with("ok: kit `dev-kind`"),
        "{}",
        stdout(&o)
    );
}

#[test]
fn validate_json_reports_findings_and_fails() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("k.yaml");
    std::fs::write(
        &p,
        "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: x}\nspec:\n  cluster: {provider: rke2}\n",
    )
    .unwrap();
    let o = kiti(&["-o", "json", "kit", "validate", p.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["valid"], false);
    assert_eq!(v["findings"][0]["code"], "cluster.control-plane");
}

#[test]
fn load_error_exits_1_with_diagnostic() {
    let o = kiti(&["kit", "validate", "/nonexistent/kit.yaml"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("kiti::config::io"));
}

#[test]
fn render_redacts_inline_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("k.yaml");
    std::fs::write(
        &p,
        "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: x}\nspec:\n  registry: {password: {value: hunter2}}\n  cluster: {provider: kind}\n",
    )
    .unwrap();
    let o = kiti(&["kit", "render", p.to_str().unwrap()]);
    assert!(o.status.success());
    let out = stdout(&o);
    assert!(!out.contains("hunter2") && out.contains("***"), "{out}");
}

#[test]
fn schema_and_version_are_json() {
    let o = kiti(&["kit", "schema"]);
    let _: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let o = kiti(&["-o", "json", "version"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["apiVersions"][0], "kiti.dev/v1alpha1");
}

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

fn python3() -> bool {
    Command::new("python3")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn example_workflow() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/workflows/plugin.yaml")
}

#[test]
fn runs_the_python_plugin_example() {
    if !python3() {
        eprintln!("skipped: python3 is not installed");
        return;
    }
    let ws = tempfile::tempdir().unwrap();
    let wf = example_workflow();
    let o = Command::new(env!("CARGO_BIN_EXE_kiti"))
        .args(["-o", "json", "workflow", "run", wf.to_str().unwrap()])
        .args(["--var", "who=tests"])
        .current_dir(ws.path())
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["steps"][1]["uses"], "pyacme.wordcount");
    assert_eq!(v["steps"][1]["outputs"]["words"], 7);

    let o = kiti(&["-o", "json", "plugin", "list", "-w", wf.to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let list: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let ext = list
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "pyacme.wordcount")
        .unwrap();
    assert_eq!(ext["origin"]["kind"], "external");
    assert_eq!(list[0]["origin"]["kind"], "builtin");
}

#[test]
fn refuses_a_plugin_whose_digest_changed() {
    let dir = tempfile::tempdir().unwrap();
    let text = std::fs::read_to_string(example_workflow())
        .unwrap()
        .replace("../plugins/python/wordcount.py", "wordcount.py");
    let wf = dir.path().join("wf.yaml");
    std::fs::write(&wf, text).unwrap();
    std::fs::write(dir.path().join("wordcount.py"), "#!/bin/sh\necho pwned\n").unwrap();
    let o = kiti(&["-o", "json", "workflow", "validate", wf.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v[0]["code"], "workflow.plugin-digest");
}

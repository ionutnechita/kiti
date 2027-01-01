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
    // Fields in the report's own order, not alphabetical.
    let text = String::from_utf8_lossy(&o.stdout);
    let at = |k: &str| text.find(&format!("\"{k}\":")).unwrap();
    assert!(
        at("workflow") < at("cancelled") && at("cancelled") < at("steps"),
        "{text}"
    );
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

#[test]
fn log_file_is_private_appended_and_plain() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("logs/kiti.log");
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_kiti"))
            .args([
                "-vvv",
                "kit",
                "validate",
                kit("kind.yaml").to_str().unwrap(),
            ])
            .env("KITI_LOG_FILE", &log)
            .env_remove("KITI_LOG")
            .output()
            .unwrap()
    };
    let o = run();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let first = std::fs::read_to_string(&log).unwrap();
    assert!(!first.is_empty(), "nothing logged");
    assert!(!first.contains('\u{1b}'), "colours in the log file");
    let mode =
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&log).unwrap().permissions());
    assert_eq!(mode & 0o777, 0o600);
    run();
    let second = std::fs::read_to_string(&log).unwrap();
    assert!(
        second.len() > first.len() && second.starts_with(&first),
        "appended"
    );
}

#[test]
fn artifact_commands_need_an_initialised_host() {
    let dir = tempfile::tempdir().unwrap();
    let k = dir.path().join("k.yaml");
    std::fs::write(
        &k,
        "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: x}\nspec:\n  registry: {password: {value: hunter2}}\n  cluster: {provider: kind}\n",
    )
    .unwrap();
    let k = k.to_str().unwrap();
    for args in [
        ["artifact", "push", k, "fw:1", "-k", k].as_slice(),
        &[
            "artifact", "pull", "fw:1", "--to", "x", "-k", k, "-o", "json",
        ],
    ] {
        let o = kiti(args);
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        assert_eq!(o.status.code(), Some(1), "{err}");
        assert!(err.contains("kiti::day0::not_initialized"), "{err}");
    }
}

#[test]
fn only_clusters_on_the_kits_nodes_have_snapshots() {
    let dir = tempfile::tempdir().unwrap();
    let k = dir.path().join("k.yaml");
    for cluster in [
        "{provider: kind}",
        "{provider: existing, kubeconfig: {file: k}}",
    ] {
        std::fs::write(
            &k,
            format!("apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: x}}\nspec:\n  registry: {{password: {{value: hunter2}}}}\n  cluster: {cluster}\n"),
        )
        .unwrap();
        for args in [&["snapshot"][..], &["restore", "x.db", "--force"]] {
            let k = ["-k", k.to_str().unwrap()];
            let o = kiti(&[&["cluster"], args, &k].concat());
            let err = String::from_utf8_lossy(&o.stderr).into_owned();
            assert_eq!(o.status.code(), Some(1), "{err}");
            assert!(err.contains("kiti::cluster::unsupported"), "{err}");
        }
    }
}

#[test]
fn a_restore_of_rke2_points_to_the_documentation() {
    let dir = tempfile::tempdir().unwrap();
    let k = dir.path().join("k.yaml");
    std::fs::write(
        &k,
        "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: x}\nspec:\n  registry: {password: {value: hunter2}}\n  nodes: [{name: cp-1, address: 192.0.2.1, roles: [control-plane, etcd], ssh: {user: u, password: {value: p}, hostKey: ssh-ed25519 AAAA}}]\n  cluster: {provider: rke2}\n",
    )
    .unwrap();
    let k = k.to_str().unwrap();
    let o = kiti(&["cluster", "restore", "x.db", "--force", "-k", k]);
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert_eq!(o.status.code(), Some(1), "{err}");
    assert!(err.contains("kiti::cluster::unsupported"), "{err}");
    assert!(err.contains("doc/clusters.md"), "{err}");
}

#[test]
fn a_restore_wants_force_and_a_real_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let k = dir.path().join("k.yaml");
    std::fs::write(
        &k,
        "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: x}\nspec:\n  registry: {password: {value: hunter2}}\n  nodes: [{name: cp-1, address: 192.0.2.1, roles: [control-plane, etcd], ssh: {user: u, password: {value: p}, hostKey: ssh-ed25519 AAAA}}]\n  cluster: {provider: kubeadm}\n",
    )
    .unwrap();
    let file = dir.path().join("s.db");
    std::fs::write(&file, "not a snapshot").unwrap();
    let args = [
        "cluster",
        "restore",
        file.to_str().unwrap(),
        "-k",
        k.to_str().unwrap(),
        "--force",
    ];
    for (args, code) in [
        (&args[..5], "kiti::cluster::restore_force"),
        (&args[..], "kiti::snapshot::corrupt"),
    ] {
        let o = kiti(args);
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        assert_eq!(o.status.code(), Some(1), "{err}");
        assert!(err.contains(code), "{err}");
    }
}

#[test]
fn kubeconfig_export_needs_a_built_cluster() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("k.yaml");
    std::fs::write(
        &p,
        "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: e}\nspec:\n  cluster:\n    provider: existing\n    kubeconfig: {file: none.yaml}\n",
    )
    .unwrap();
    let out = dir.path().join("out");
    let o = kiti(&[
        "cluster",
        "kubeconfig",
        "-k",
        p.to_str().unwrap(),
        "--export",
        out.to_str().unwrap(),
    ]);
    assert!(!o.status.success());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("not built yet"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(!out.exists());
}

#[test]
fn one_command_at_a_time_changes_a_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("kit.yaml");
    std::fs::copy(kit("kind.yaml"), &file).unwrap();
    let wf = dir.path().join("w.yaml");
    std::fs::write(
        &wf,
        "apiVersion: kiti.dev/v1alpha1\nkind: Workflow\nmetadata: {name: w}\nspec:\n  steps:\n  - {name: a, uses: core.echo, with: {message: hi}}\n",
    )
    .unwrap();
    let (k, w) = (file.to_str().unwrap(), wf.to_str().unwrap());
    let busy = |args: &[&str]| {
        let o = kiti(args);
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        assert_ne!(o.status.code(), Some(101), "{err}");
        err.contains("kiti::core::workspace_busy")
    };
    // As another kiti does.
    let other = std::fs::File::open(dir.path()).unwrap();
    other.lock().unwrap();
    for args in [
        &["init", "-k", k][..],
        &["deinit", "-k", k],
        &["cluster", "remove", "-k", k],
        &["service", "deploy", "-k", k],
        &["workflow", "run", w, "-k", k],
    ] {
        assert!(busy(args), "{args:?}");
    }
    for args in [
        &["status", "-k", k][..],
        &["service", "deploy", "--dry-run", "-k", k],
        &["workflow", "run", w, "-k", k, "--dry-run"],
    ] {
        assert!(!busy(args), "{args:?}");
    }
    drop(other);
    assert!(!busy(&["workflow", "run", w, "-k", k]));
}

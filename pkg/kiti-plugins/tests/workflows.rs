// SPDX-License-Identifier: Apache-2.0
//! The workflows shipped in `data/workflows`, run end to end: with the real
//! plugins where they only touch the workspace, with mocks where they would
//! touch hosts or containers.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kiti_core::Workspace;
use kiti_plugin::mock::Mock;
use kiti_workflow::{RunOptions, StepStatus};
use serde_json::json;

fn data(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../data")
        .join(rel)
}

#[test]
fn every_shipped_workflow_is_valid() {
    let registry = kiti_plugins::builtin();
    let mut n = 0;
    for entry in std::fs::read_dir(data("workflows")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "yaml") {
            kiti_workflow::load(&path, &registry)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            n += 1;
        }
    }
    assert!(n >= 2);
}

/// The registries `service.build` mirrors are part of the nodes'
/// configuration, which `cluster.build` writes. The machines of `metal3`
/// only exist after `cluster.build`, which must not wait for a `build` spec
/// that runs on them.
#[test]
fn shipped_workflows_mirror_before_they_build_the_cluster() {
    let registry = kiti_plugins::builtin();
    let (mut waits, mut parallel) = (Vec::new(), Vec::new());
    for entry in std::fs::read_dir(data("workflows")).unwrap() {
        let lw = kiti_workflow::load(&entry.unwrap().path(), &registry).unwrap();
        let step = |uses: &str| lw.workflow.spec.steps.iter().position(|s| s.uses == uses);
        let (Some(mirror), Some(cluster)) = (step("service.build"), step("cluster.build")) else {
            continue;
        };
        if lw.graph.deps[cluster].contains(&mirror) {
            waits.push(lw.name().to_owned());
        } else {
            parallel.push(lw.name().to_owned());
        }
    }
    waits.sort();
    assert_eq!(waits, ["kind", "kubeadm", "pxe", "rke2"]);
    assert_eq!(parallel, ["metal3"]);
}

fn kit(dir: &Path) -> Arc<kiti_config::LoadedKit> {
    let file = dir.join("kit.yaml");
    std::fs::write(
        &file,
        "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: wf-test}\nspec:\n  \
         cluster: {provider: kind}\n",
    )
    .unwrap();
    Arc::new(kiti_config::Loader::new().load(&file).unwrap())
}

#[tokio::test]
async fn day0_workflow_against_mocks() {
    let ws = tempfile::tempdir().unwrap();
    let mut registry = kiti_plugins::builtin();
    let init = Mock::new("day0.init").output(json!({
        "registry": {"url": "https://10.0.0.1:9000"},
        "caCertificate": "/ws/.kiti/pki/ca.crt",
    }));
    let exec = Mock::new("executor.run")
        .fail_first(1)
        .output(json!({"steps": []}));
    registry.replace(Arc::new(init.clone()));
    registry.replace(Arc::new(exec.clone()));

    let lw = kiti_workflow::load(&data("workflows/day0.yaml"), &registry).unwrap();
    let mut opts = RunOptions::new(Workspace::new(ws.path()));
    opts.kit = Some(kit(ws.path()));
    opts.retry_backoff = std::time::Duration::from_millis(1);
    opts.vars = BTreeMap::from([("ntp".into(), "a.example,b.example".into())]);
    let report = kiti_workflow::run(&lw, &registry, &opts).await.unwrap();
    assert!(report.success(), "{report}");
    assert_eq!(exec.calls().len(), 2, "retried once");
    assert_eq!(
        exec.calls()[1],
        json!({"spec": "../executor/node-time-sync.yaml", "vars": {"ntp": "a.example,b.example"}})
    );
    let summary = report.steps.iter().find(|s| s.id == "summary").unwrap();
    assert_eq!(
        summary.outputs,
        Some(json!({"registry": "https://10.0.0.1:9000", "caCertificate": "/ws/.kiti/pki/ca.crt"}))
    );
}

#[tokio::test]
async fn tool_install_workflow_with_real_plugins() {
    let ws = tempfile::tempdir().unwrap();
    // Build an archive holding `tool-1.0/bin/tool`.
    let src = tempfile::tempdir().unwrap();
    let bin = src.path().join("tool-1.0/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("tool"), "#!/bin/sh\necho tool 1.0\n").unwrap();
    std::fs::set_permissions(
        bin.join("tool"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let archive = src.path().join("tool.tar.gz");
    let ok = std::process::Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(src.path())
        .arg("tool-1.0")
        .status()
        .unwrap();
    assert!(ok.success());
    let digest = kiti_artifact::Digest::compute(
        kiti_artifact::Algorithm::Sha256,
        &std::fs::read(&archive).unwrap(),
    );

    let registry = kiti_plugins::builtin();
    let lw = kiti_workflow::load(&data("workflows/tool-install.yaml"), &registry).unwrap();
    let mut opts = RunOptions::new(Workspace::new(ws.path()));
    opts.vars = BTreeMap::from([
        ("url".into(), format!("file://{}", archive.display())),
        ("digest".into(), digest.to_string()),
        ("binary".into(), "tool-1.0/bin/tool".into()),
    ]);
    let report = kiti_workflow::run(&lw, &registry, &opts).await.unwrap();
    assert!(report.success(), "{report}");
    let check = report.steps.iter().find(|s| s.id == "check").unwrap();
    assert_eq!(check.outputs.as_ref().unwrap()["stdout"], "tool 1.0\n");
    assert!(ws.path().join("tools/tool-1.0/bin/tool").exists());

    // Second run: everything reusable is reused; the assertion re-checks.
    let report = kiti_workflow::run(&lw, &registry, &opts).await.unwrap();
    let st: Vec<_> = report.steps.iter().map(|s| s.status.clone()).collect();
    assert_eq!(
        st,
        [
            StepStatus::Reused,
            StepStatus::Reused,
            StepStatus::Reused,
            StepStatus::Ok
        ]
    );

    // A wrong digest fails the download and nothing after it runs.
    opts.vars
        .insert("digest".into(), format!("sha256:{}", "0".repeat(64)));
    let report = kiti_workflow::run(&lw, &registry, &opts).await.unwrap();
    assert!(
        matches!(&report.steps[0].status, StepStatus::Failed(m) if m.contains("digest")),
        "{report}"
    );
    assert_eq!(
        report.steps[0].attempts, 1,
        "a digest mismatch is not retried"
    );
    assert!(matches!(report.steps[1].status, StepStatus::NotRun(_)));
}

#[tokio::test]
async fn plugins_reject_bad_input_before_running() {
    let registry = kiti_plugins::builtin();
    let exec = registry.get("core.exec").unwrap();
    let e = exec
        .validate(&json!({"argv": ["true"], "sudoo": true}))
        .unwrap_err();
    assert!(e.message.contains("sudoo"), "{}", e.message);
    let assert = registry.get("core.assert").unwrap();
    assert!(assert.validate(&json!({"that": "yes"})).is_err());
    assert!(
        registry
            .get("day0.init")
            .unwrap()
            .validate(&serde_json::Value::Null)
            .is_ok()
    );
}

#[tokio::test]
async fn node_workflows_pass_host_key_trust_as_a_bool() {
    for (file, steps) in [
        (
            "workflows/rke2.yaml",
            &[
                "day0.init",
                "service.build",
                "cluster.build",
                "service.deploy",
            ][..],
        ),
        (
            "workflows/kubeadm.yaml",
            &[
                "day0.init",
                "service.build",
                "cluster.build",
                "service.deploy",
            ],
        ),
        (
            "workflows/pxe.yaml",
            &[
                "day0.init",
                "service.build",
                "os.provision",
                "cluster.build",
                "service.deploy",
            ],
        ),
    ] {
        for (var, want) in [(None, false), (Some("true"), true)] {
            let ws = tempfile::tempdir().unwrap();
            let mut registry = kiti_plugins::builtin();
            let mocks: Vec<Mock> = steps
                .iter()
                .map(|s| Mock::new(*s).output(json!({})))
                .collect();
            for m in &mocks {
                registry.replace(Arc::new(m.clone()));
            }
            let lw = kiti_workflow::load(&data(file), &registry).unwrap();
            let mut opts = RunOptions::new(Workspace::new(ws.path()));
            opts.kit = Some(kit(ws.path()));
            if let Some(v) = var {
                opts.vars = BTreeMap::from([("accept_new_host_keys".into(), v.into())]);
            }
            let report = kiti_workflow::run(&lw, &registry, &opts).await.unwrap();
            assert!(report.success(), "{file}: {report}");
            for step in ["service.build", "cluster.build"] {
                let at = steps.iter().position(|s| *s == step).unwrap();
                // Runs while the nodes still answer with their old system.
                let unset = file == "workflows/pxe.yaml" && step == "service.build";
                let with = json!({"acceptNewHostKeys": want});
                assert_eq!(
                    mocks[at].calls(),
                    [if unset { json!(null) } else { with }],
                    "{file}: {step}"
                );
            }
            for (m, s) in mocks.iter().zip(steps) {
                assert_eq!(m.calls().len(), 1, "{file}: {s}");
            }
        }
    }
}

#[test]
fn only_plugins_that_ignore_the_kit_are_reused() {
    let reusable: Vec<String> = kiti_plugins::builtin()
        .infos()
        .into_iter()
        .filter(|p| p.reusable)
        .map(|p| p.name)
        .collect();
    assert_eq!(
        reusable,
        ["core.download", "core.echo", "core.exec", "core.extract"]
    );
}

#[test]
fn lifecycle_plugins_are_registered_with_typed_inputs() {
    let r = kiti_plugins::builtin();
    let ok = |name: &str, v: serde_json::Value| r.get(name).unwrap().validate(&v).is_ok();
    assert!(ok("day0.deinit", json!({"purge": true})));
    assert!(!ok("day0.deinit", json!({"purg": true})));
    assert!(ok("cluster.join", json!({"nodes": ["w-1"]})));
    assert!(!ok("cluster.join", json!({})));
    assert!(ok("cluster.remove", json!({})));
    assert!(ok("os.deprovision", json!({"nodes": ["n1"]})));
    assert!(ok("service.remove", json!({"name": "metrics-server"})));
    assert!(!ok("service.remove", json!({})));
    assert!(ok("service.list", json!({})));
}

#[test]
fn cli_only_features_have_typed_plugins() {
    let r = kiti_plugins::builtin();
    let ok = |name: &str, v: serde_json::Value| r.get(name).unwrap().validate(&v).is_ok();
    assert!(ok("cluster.build", json!({"downloadOnly": true})));
    assert!(ok(
        "image.import",
        json!({"files": ["a.tar"], "name": "app:1"})
    ));
    assert!(ok("image.import", json!({"localImages": ["sensor:1.4.0"]})));
    assert!(!ok("image.import", json!({"local": ["x"]})));
    assert!(ok("pki.list", json!({})));
    assert!(ok("pki.rotate", json!({"action": "finish", "force": true})));
    assert!(ok("pki.rotate", json!({})));
    assert!(!ok("pki.rotate", json!({"action": "everything"})));
    assert!(ok(
        "cluster.kubeconfig",
        json!({"export": "out/admin.kubeconfig"})
    ));
    assert!(ok(
        "catalog.pin",
        json!({"repo": "https://charts.example", "chart": "x", "version": "1.0.0"})
    ));
    assert!(!ok(
        "catalog.pin",
        json!({"repo": "https://charts.example"})
    ));
    // Typed outputs carry a schema, not just `any`.
    for name in [
        "pki.list",
        "pki.rotate",
        "cluster.kubeconfig",
        "catalog.pin",
    ] {
        let out = serde_json::to_string(&r.get(name).unwrap().info().output).unwrap();
        assert!(
            out.contains("properties") || out.contains("items"),
            "{name}: {out}"
        );
    }
}

#[tokio::test]
async fn pki_plugins_against_a_workspace() {
    let ws = tempfile::tempdir().unwrap();
    let k = kit(ws.path());
    let ctx = kiti_plugin::PluginContext {
        workspace: Workspace::new(ws.path()),
        kit: Some(k.clone()),
        base_dir: ws.path().to_owned(),
        workflow: "t".into(),
        step: "s".into(),
        cancel: tokio_util::sync::CancellationToken::default(),
        notifier: None,
    };
    let r = kiti_plugins::builtin();
    let list = r
        .get("pki.list")
        .unwrap()
        .run(&ctx, json!({}))
        .await
        .unwrap();
    assert_eq!(list, json!([]));
    // No CA yet: rotation refuses.
    let err = r
        .get("pki.rotate")
        .unwrap()
        .run(&ctx, json!({"action": "finish"}))
        .await
        .unwrap_err();
    assert!(err.chain().contains("kiti init"), "{}", err.chain());
    let err = r
        .get("pki.rotate")
        .unwrap()
        .run(&ctx, json!({"force": true}))
        .await
        .unwrap_err();
    assert!(err.chain().contains("force"), "{}", err.chain());
}

#[tokio::test]
async fn a_damaged_ca_is_replaced_and_what_must_follow_is_named() {
    use kiti_plugins::pki::{RotateAction, rotate};
    let certs = kiti_pki::CaOptions::default();
    // Without its key, the old CA can still be trusted.
    let ws = tempfile::tempdir().unwrap();
    let k = kit(ws.path());
    let pki = kiti_pki::Pki::for_workspace(&Workspace::new(ws.path()));
    let old = pki.ensure_ca(&certs).unwrap();
    std::fs::write(old.key_path(), "damaged").unwrap();
    assert!(rotate(&k, RotateAction::Leaves, false).await.is_err());
    let r = rotate(&k, RotateAction::Ca, false).await.unwrap();
    assert!(r.rotating && r.previous_ca_trusted);
    assert!(r.next_steps[0].contains("first run `kiti cluster build`"));

    // Without its certificate it cannot: the registry comes first.
    let ws = tempfile::tempdir().unwrap();
    let k = kit(ws.path());
    let pki = kiti_pki::Pki::for_workspace(&Workspace::new(ws.path()));
    let old = pki.ensure_ca(&certs).unwrap();
    std::fs::write(old.cert_path(), "damaged").unwrap();
    let r = rotate(&k, RotateAction::Ca, false).await.unwrap();
    assert!(r.rotating && !r.previous_ca_trusted);
    assert!(r.next_steps[0].contains("no longer trusted"), "{r:?}");
    assert!(r.next_steps[1].contains("first run `kiti init`"), "{r:?}");
    assert!(r.next_steps[2].contains("`kiti cluster build`"), "{r:?}");
}

#[tokio::test]
async fn finish_completes_an_interrupted_replacement() {
    use kiti_plugins::pki::{RotateAction, rotate};
    let certs = kiti_pki::CaOptions::default();
    let ws = tempfile::tempdir().unwrap();
    let k = kit(ws.path());
    let pki = kiti_pki::Pki::for_workspace(&Workspace::new(ws.path()));
    pki.ensure_ca(&certs).unwrap();
    let old = pki.ca_dir().join("old.crt");
    std::fs::copy(pki.ca_dir().join("ca.crt"), &old).unwrap();
    // The new key is in place, the new certificate is not.
    let new = pki.rotate_ca(&certs).unwrap();
    std::fs::rename(new.cert_path(), pki.ca_dir().join("ca.crt.new")).unwrap();
    std::fs::rename(&old, new.cert_path()).unwrap();
    assert!(pki.load_ca().is_err());
    rotate(&k, RotateAction::Finish, false).await.unwrap();
    assert_eq!(pki.load_ca().unwrap().unwrap().cert_pem(), new.cert_pem());
}

#[tokio::test]
async fn a_rotation_is_not_finished_before_the_services_restarted() {
    use kiti_day0::StartedWith;
    use kiti_plugins::pki::{RotateAction, rotate};
    let certs = kiti_pki::CaOptions::default();
    let leaf = kiti_pki::LeafOptions::new("s", kiti_pki::Usage::ServerAuth).dns("localhost");
    let ws = tempfile::tempdir().unwrap();
    let k = kit(ws.path());
    let pki = kiti_pki::Pki::for_workspace(&Workspace::new(ws.path()));
    let old = pki.ensure_ca(&certs).unwrap();
    for bundle in ["registry", "ironic"] {
        pki.ensure_leaf(&old, bundle, &leaf).unwrap();
    }
    rotate(&k, RotateAction::Ca, false).await.unwrap();
    // Each run writes the new certificate, then is interrupted.
    let new = pki.load_ca().unwrap().unwrap();
    let dir = |service: &str| ws.path().join(".kiti").join(service);
    let cert = |bundle| pki.bundle_dir(bundle).unwrap().join("tls.crt");
    let services = ["registry", "ironic"].map(|name| {
        let started = StartedWith::open(&dir(name), vec![cert(name)]).unwrap();
        pki.ensure_leaf(&new, name, &leaf).unwrap();
        started
    });
    let e = rotate(&k, RotateAction::Finish, false).await.unwrap_err();
    assert!(e.to_string().contains("registry, ironic"), "{e}");
    assert!(pki.rotating());

    // Ironic was removed, the registry restarted.
    std::fs::remove_dir_all(dir("ironic")).unwrap();
    let digests = services[0].restart_needed().unwrap().unwrap();
    services[0].save(&digests).unwrap();
    rotate(&k, RotateAction::Finish, false).await.unwrap();
    assert!(!pki.rotating());
}

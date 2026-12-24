// SPDX-License-Identifier: Apache-2.0
//! The example plugin, built by cargo, driven by kiti's workflow engine
//! next to built-in plugins.

use std::path::Path;

use kiti_core::Workspace;
use kiti_workflow::{RunOptions, StepStatus, WorkflowError, WorkflowReport};
use sha2::{Digest, Sha256};

const PLUGIN: &str = env!("CARGO_BIN_EXE_acme-plugin");

fn digest(path: &str) -> String {
    hex::encode(Sha256::digest(std::fs::read(path).unwrap()))
}

fn workflow(dir: &Path, sha256: &str) -> std::path::PathBuf {
    let text = format!(
        r#"apiVersion: kiti.dev/v1alpha1
kind: Workflow
metadata: {{name: acme}}
spec:
  inputs:
    who: {{default: world}}
  plugins:
    - path: {PLUGIN}
      sha256: {sha256}
  steps:
    - id: greet
      uses: core.echo
      with: {{who: "{{{{ vars.who }}}}"}}
    - id: render
      uses: acme.render
      with:
        template: "hello ${{who}}, $$5"
        values: {{who: "{{{{ steps.greet.outputs.who }}}}"}}
        dest: out/hello.txt
    - id: sum
      uses: acme.checksum
      with: {{path: "{{{{ steps.render.outputs.path }}}}"}}
    - id: same
      uses: core.assert
      with:
        that: "{{{{ steps.sum.outputs.sha256 == steps.render.outputs.sha256 }}}}"
"#
    );
    let path = dir.join("wf.yaml");
    std::fs::write(&path, text).unwrap();
    path
}

async fn run(path: &Path, ws: &Path) -> Result<WorkflowReport, WorkflowError> {
    let mut registry = kiti_plugins::builtin();
    let wf = kiti_workflow::parse(path)?;
    kiti_workflow::load_plugins(path, &wf, &mut registry).await?;
    let lw = kiti_workflow::load(path, &registry)?;
    let mut opts = RunOptions::new(Workspace::new(ws));
    opts.vars.insert("who".into(), "acme".into());
    kiti_workflow::run(&lw, &registry, &opts).await
}

fn status(r: &WorkflowReport, id: &str) -> StepStatus {
    r.steps.iter().find(|s| s.id == id).unwrap().status.clone()
}

#[tokio::test]
async fn runs_next_to_built_ins_and_resumes() {
    let dir = tempfile::tempdir().unwrap();
    let path = workflow(dir.path(), &digest(PLUGIN));
    let r = run(&path, dir.path()).await.unwrap();
    assert!(r.success(), "{r}");
    let file = dir.path().join("out/hello.txt");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello acme, $5");
    let sum = r.steps.iter().find(|s| s.id == "sum").unwrap();
    assert_eq!(sum.outputs.as_ref().unwrap()["bytes"], 14);
    // The step's working directory was created for it.
    assert!(dir.path().join(".kiti/run/plugins/acme/render").is_dir());

    // Second run: `render` is reusable, `acme.checksum` is not.
    let r = run(&path, dir.path()).await.unwrap();
    assert!(r.success(), "{r}");
    assert_eq!(status(&r, "render"), StepStatus::Reused);
    assert_eq!(status(&r, "sum"), StepStatus::Ok);
}

#[tokio::test]
async fn wrong_digest_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = workflow(dir.path(), &"0".repeat(64));
    let Err(WorkflowError::Invalid(findings)) = run(&path, dir.path()).await else {
        panic!("expected findings");
    };
    assert_eq!(findings[0].code, "workflow.plugin-digest");
    assert!(!dir.path().join("out").exists());
}

#[tokio::test]
async fn plugin_validation_runs_before_anything() {
    let dir = tempfile::tempdir().unwrap();
    let path = workflow(dir.path(), &digest(PLUGIN));
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("dest: out/hello.txt", "dest: ../escape.txt")
        // Static input: checked by the plugin when the workflow loads.
        .replace(
            r#"values: {who: "{{ steps.greet.outputs.who }}"}"#,
            "values: {who: x}",
        );
    std::fs::write(&path, text).unwrap();
    let Err(WorkflowError::Invalid(findings)) = run(&path, dir.path()).await else {
        panic!("expected findings");
    };
    assert_eq!(findings[0].code, "workflow.plugin-input");
    assert!(
        findings[0].message.contains("inside the workspace"),
        "{}",
        findings[0].message
    );
}

// SPDX-License-Identifier: Apache-2.0
//! Executor behaviour, using local transports as stand-in nodes.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use kiti_api::v1alpha1::{Executor, Node};
use kiti_exec::Local;
use kiti_executor::{
    ExecutorError, FilePusher, ImageExporter, ImagePusher, Inventory, RunOptions, Runner, Staging,
    Status, Target,
};
use serde_json::json;

fn node(name: &str, ip: &str, roles: &str, labels: &str) -> Node {
    serde_norway::from_str(&format!(
        "{{name: {name}, address: {ip}, roles: [{roles}], labels: {{{labels}}}}}"
    ))
    .unwrap()
}

fn inventory() -> Inventory {
    let nodes = [
        node("cp-1", "10.0.0.1", "control-plane, etcd", ""),
        node("w-1", "10.0.0.2", "worker", "gpu: 'true'"),
        node("w-2", "10.0.0.3", "worker", ""),
    ];
    Inventory {
        day0: Some(Target::day0(Arc::new(Local::default()))),
        nodes: nodes
            .into_iter()
            .map(|n| {
                let t = Arc::new(Local::new(n.name.clone()));
                Target::node(n, t)
            })
            .collect(),
        ..Inventory::default()
    }
}

fn spec(yaml: &str) -> Executor {
    let doc = format!(
        "apiVersion: kiti.dev/v1alpha1\nkind: Executor\nmetadata: {{name: t}}\nspec:\n{yaml}"
    );
    serde_norway::from_str(&doc).unwrap_or_else(|e| panic!("{e}\n{doc}"))
}

fn opts(dir: &Path) -> RunOptions {
    RunOptions {
        vars: BTreeMap::from([("dir".to_owned(), json!(dir.display().to_string()))]),
        base_dir: dir.to_owned(),
        ..RunOptions::default()
    }
}

fn exists(dir: &Path, f: &str) -> bool {
    dir.join(f).exists()
}

#[tokio::test]
async fn selects_by_role_and_templates_per_target() {
    let d = tempfile::tempdir().unwrap();
    let s = spec(
        r#"
  steps:
    - name: mark
      targets: { roles: [worker] }
      commands:
        - type: run
          argv: [touch, "{{ vars.dir }}/{{ node.name }}-{{ node.address }}"]
"#,
    );
    let rep = Runner::default()
        .run(&s.spec, &inventory(), &opts(d.path()))
        .await
        .unwrap();
    assert!(rep.success(), "{rep}");
    assert!(exists(d.path(), "w-1-10.0.0.2") && exists(d.path(), "w-2-10.0.0.3"));
    assert!(!exists(d.path(), "cp-1-10.0.0.1"));
}

#[tokio::test]
async fn when_skips_and_first_limits() {
    let d = tempfile::tempdir().unwrap();
    let s = spec(
        r#"
  steps:
    - name: gpu
      when: node.labels.gpu is defined and node.labels.gpu == "true"
      commands: [{ type: run, argv: [touch, "{{ vars.dir }}/gpu-{{ target }}"] }]
    - name: init
      targets: { first: true }
      commands: [{ type: run, argv: [touch, "{{ vars.dir }}/init-{{ target }}"] }]
"#,
    );
    let rep = Runner::default()
        .run(&s.spec, &inventory(), &opts(d.path()))
        .await
        .unwrap();
    assert!(rep.success(), "{rep}");
    let gpu: Vec<_> = rep.steps[0]
        .results
        .iter()
        .map(|r| (&r.target[..], &r.status))
        .collect();
    assert_eq!(
        gpu,
        [
            ("cp-1", &Status::Skipped),
            ("w-1", &Status::Ok),
            ("w-2", &Status::Skipped)
        ]
    );
    assert_eq!(rep.steps[1].results.len(), 1);
    assert!(exists(d.path(), "init-cp-1"));
}

#[tokio::test]
async fn failure_stops_later_steps_unless_continue() {
    let d = tempfile::tempdir().unwrap();
    let s = spec(
        r#"
  steps:
    - name: soft
      continueOnError: true
      targets: { nodes: [w-1] }
      commands: [{ type: script, script: "echo soft-fail >&2; exit 2" }]
    - name: hard
      targets: { nodes: [w-2] }
      commands: [{ type: run, argv: ["false"] }]
    - name: never
      targets: { day0: true }
      commands: [{ type: run, argv: [touch, "{{ vars.dir }}/never"] }]
"#,
    );
    let rep = Runner::default()
        .run(&s.spec, &inventory(), &opts(d.path()))
        .await
        .unwrap();
    assert!(!rep.success());
    assert_eq!(rep.steps.len(), 2);
    assert_eq!(rep.stopped_at.as_deref(), Some("hard"));
    let Status::Failed(e) = &rep.steps[0].results[0].status else {
        panic!()
    };
    assert!(e.contains("soft-fail"), "{e}");
    assert!(!exists(d.path(), "never"));
}

#[tokio::test]
async fn selector_errors_abort_before_anything_runs() {
    let d = tempfile::tempdir().unwrap();
    let s = spec(
        r#"
  steps:
    - name: ok
      targets: { day0: true }
      commands: [{ type: run, argv: [touch, "{{ vars.dir }}/ran"] }]
    - name: typo
      targets: { nodes: [w-9] }
      commands: [{ type: run, argv: ["true"] }]
"#,
    );
    let err = Runner::default()
        .run(&s.spec, &inventory(), &opts(d.path()))
        .await
        .unwrap_err();
    assert!(matches!(err, ExecutorError::Selector { .. }), "{err}");
    assert!(!exists(d.path(), "ran"));
}

#[tokio::test]
async fn dry_run_renders_without_executing() {
    let d = tempfile::tempdir().unwrap();
    let s = spec(
        r#"
  steps:
    - name: plan
      targets: { roles: [control-plane] }
      commands:
        - { type: run, sudo: true, argv: [touch, "{{ vars.dir }}/x y"] }
        - { type: put, dst: "{{ vars.dir }}/f", content: "hello {{ target }}", mode: "0600" }
"#,
    );
    let mut o = opts(d.path());
    o.dry_run = true;
    let rep = Runner::default()
        .run(&s.spec, &inventory(), &o)
        .await
        .unwrap();
    let Status::Planned(cmds) = &rep.steps[0].results[0].status else {
        panic!("{rep}")
    };
    assert!(
        cmds[0].starts_with("sudo touch '") && cmds[0].ends_with("x y'"),
        "{cmds:?}"
    );
    assert!(cmds[1].contains("10 bytes, mode 600"), "{cmds:?}");
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn put_and_fetch() {
    use std::os::unix::fs::PermissionsExt as _;
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("local.txt"), "from-src").unwrap();
    let s = spec(
        r#"
  steps:
    - name: files
      targets: { nodes: [cp-1] }
      commands:
        - { type: put, dst: "{{ vars.dir }}/remote-{{ target }}", content: "hi {{ node.name }}" }
        - { type: put, dst: "{{ vars.dir }}/copied", src: local.txt }
        - { type: fetch, src: "{{ vars.dir }}/remote-{{ target }}", dst: "out/{{ target }}.txt" }
"#,
    );
    let rep = Runner::default()
        .run(&s.spec, &inventory(), &opts(d.path()))
        .await
        .unwrap();
    assert!(rep.success(), "{rep}");
    assert_eq!(
        std::fs::read_to_string(d.path().join("out/cp-1.txt")).unwrap(),
        "hi cp-1"
    );
    assert_eq!(
        std::fs::read_to_string(d.path().join("copied")).unwrap(),
        "from-src"
    );
    // What was fetched may be a credential: private to the operator.
    let fetched = std::fs::metadata(d.path().join("out/cp-1.txt")).unwrap();
    assert_eq!(fetched.permissions().mode() & 0o777, 0o600);
}

#[tokio::test]
async fn targets_run_concurrently() {
    let d = tempfile::tempdir().unwrap();
    let s = spec(
        r#"
  concurrency: 3
  steps:
    - name: sleep
      commands: [{ type: run, argv: [sleep, "0.4"] }]
"#,
    );
    let start = Instant::now();
    let rep = Runner::default()
        .run(&s.spec, &inventory(), &opts(d.path()))
        .await
        .unwrap();
    assert!(rep.success());
    assert!(
        start.elapsed().as_millis() < 1000,
        "took {:?}",
        start.elapsed()
    );
}

#[tokio::test]
async fn structural_validation() {
    let inv = inventory();
    let d = tempfile::tempdir().unwrap();
    for bad in [
        "  steps:\n    - {name: a, commands: [{type: put, dst: x, content: c, src: y}]}\n",
        "  steps:\n    - {name: a, targets: {day0: true, roles: [worker]}, commands: [{type: run, argv: [x]}]}\n",
        "  steps:\n    - {name: a, commands: []}\n",
        "  steps:\n    - {name: a, commands: [{type: put, dst: x, content: c, mode: '999'}]}\n",
        "  concurrency: 0\n  steps: []\n",
    ] {
        let err = Runner::default()
            .run(&spec(bad).spec, &inv, &opts(d.path()))
            .await
            .unwrap_err();
        assert!(matches!(err, ExecutorError::Invalid(_)), "{bad}: {err}");
    }
}

#[tokio::test]
async fn globals_are_visible_but_cannot_replace_builtins() {
    let d = tempfile::tempdir().unwrap();
    let s = spec(
        r#"
  steps:
    - name: ctx
      targets: { day0: true }
      commands:
        - type: run
          argv: [touch, "{{ vars.dir }}/{{ registry.host }}-{{ registry.port }}-{{ kit.metadata.name }}-{{ target }}"]
"#,
    );
    let mut o = opts(d.path());
    o.globals = serde_json::from_value(json!({
        "registry": {"host": "10.0.0.9", "port": 9601},
        "kit": {"metadata": {"name": "edge"}},
        "target": "spoofed",
    }))
    .unwrap();
    let rep = Runner::default()
        .run(&s.spec, &inventory(), &o)
        .await
        .unwrap();
    assert!(rep.success(), "{rep}");
    let day0 = rep.steps[0].results[0].target.clone();
    assert!(exists(d.path(), &format!("10.0.0.9-9601-edge-{day0}")));
}

#[tokio::test]
async fn push_image_fetches_the_archive_and_hands_it_to_the_pusher() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("img.tar"), b"archive-bytes").unwrap();
    let s = spec(
        r#"
  steps:
    - name: push
      targets: { day0: true }
      commands:
        - { type: pushImage, archive: "{{ vars.dir }}/img.tar", image: "apps/x:{{ target | length }}.0" }
"#,
    );
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    let mut o = opts(d.path());
    o.pusher = Some(ImagePusher(Arc::new(move |data, image| {
        log.lock().unwrap().push((data, image.clone()));
        Box::pin(async move { Ok(format!("reg/{image}")) })
    })));
    let rep = Runner::default()
        .run(&s.spec, &inventory(), &o)
        .await
        .unwrap();
    assert!(rep.success(), "{rep}");
    assert_eq!(
        *seen.lock().unwrap(),
        [(
            b"archive-bytes".to_vec(),
            format!("apps/x:{}.0", rep.steps[0].results[0].target.len())
        )]
    );

    // Without a registry the command fails, it is not skipped.
    let rep = Runner::default()
        .run(&s.spec, &inventory(), &opts(d.path()))
        .await
        .unwrap();
    assert!(!rep.success());

    let dry = RunOptions {
        dry_run: true,
        ..opts(d.path())
    };
    let rep = Runner::default()
        .run(&s.spec, &inventory(), &dry)
        .await
        .unwrap();
    let Status::Planned(cmds) = &rep.steps[0].results[0].status else {
        panic!("{rep}");
    };
    assert!(cmds[0].starts_with("push image"), "{cmds:?}");
}

#[tokio::test]
async fn push_image_from_the_local_store() {
    let d = tempfile::tempdir().unwrap();
    let s = spec(
        r#"
  steps:
    - name: push
      targets: { day0: true }
      commands:
        - { type: pushImage, localImage: "sensor:{{ vars.v }}", image: "apps/sensor:{{ vars.v }}" }
"#,
    );
    let pushed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = pushed.clone();
    let mut o = opts(d.path());
    o.vars.insert("v".into(), json!("1.4.0"));
    o.pusher = Some(ImagePusher(Arc::new(move |data, image| {
        log.lock().unwrap().push((data, image.clone()));
        Box::pin(async move { Ok(format!("reg/{image}")) })
    })));
    // No runtime: the command fails.
    let rep = Runner::default()
        .run(&s.spec, &inventory(), &o)
        .await
        .unwrap();
    assert!(!rep.success());
    o.exporter = Some(ImageExporter(Arc::new(|image| {
        Box::pin(async move { Ok(format!("tar of {image}").into_bytes()) })
    })));
    let rep = Runner::default()
        .run(&s.spec, &inventory(), &o)
        .await
        .unwrap();
    assert!(rep.success(), "{rep}");
    assert_eq!(
        *pushed.lock().unwrap(),
        [(
            b"tar of sensor:1.4.0".to_vec(),
            "apps/sensor:1.4.0".to_owned()
        )]
    );
}

#[tokio::test]
async fn push_image_needs_one_source_and_local_needs_day0() {
    for (cmd, targets) in [
        (r#"{ type: pushImage, image: "a:1" }"#, "{ day0: true }"),
        (
            r#"{ type: pushImage, archive: x.tar, localImage: a, image: "a:1" }"#,
            "{ day0: true }",
        ),
        (
            r#"{ type: pushImage, localImage: a, image: "a:1" }"#,
            "{ roles: [worker] }",
        ),
    ] {
        let s = spec(&format!(
            "  steps:\n    - name: p\n      targets: {targets}\n      commands: [{cmd}]\n"
        ));
        let err = kiti_executor::validate_spec(&s.spec).unwrap_err();
        assert!(matches!(err, ExecutorError::Invalid(_)), "{cmd}: {err}");
    }
}

#[tokio::test]
async fn push_file_from_day0_and_nodes() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("bios.bin");
    std::fs::write(&file, b"firmware").unwrap();
    let s = spec(
        r#"
  steps:
    - name: day0
      targets: { day0: true }
      commands: [{ type: pushFile, src: "{{ vars.dir }}/bios.bin", artifact: "fw/bios:{{ vars.v }}" }]
    - name: node
      targets: { nodes: [w-1] }
      commands: [{ type: pushFile, src: "{{ vars.dir }}/bios.bin", artifact: "fw/{{ target }}:1" }]
"#,
    );
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    let mut o = opts(d.path());
    o.vars.insert("v".into(), json!("1.2"));
    // Without a registry the command fails, it is not skipped.
    let rep = Runner::default()
        .run(&s.spec, &inventory(), &o)
        .await
        .unwrap();
    assert!(!rep.success());

    let scratch = d.path().join("cache");
    o.file_pusher = Some(FilePusher {
        staging: Staging::new(scratch.clone()),
        push: Arc::new(move |path, name, artifact| {
            use std::os::unix::fs::PermissionsExt as _;
            let data = std::fs::read(&path).unwrap();
            let dir = path.parent().unwrap().metadata().unwrap();
            if path.file_name().unwrap() == "file" {
                assert_eq!(dir.permissions().mode() & 0o777, 0o700);
            }
            log.lock().unwrap().push((path, name, artifact, data));
            Box::pin(async { Ok(String::new()) })
        }),
    });
    let rep = Runner::default()
        .run(&s.spec, &inventory(), &o)
        .await
        .unwrap();
    assert!(rep.success(), "{rep}");
    let seen = std::mem::take(&mut *seen.lock().unwrap());
    let artifacts: Vec<&str> = seen.iter().map(|s| s.2.as_str()).collect();
    assert_eq!(artifacts, ["fw/bios:1.2", "fw/w-1:1"]);
    for (_, name, _, data) in &seen {
        assert_eq!(name.as_deref(), Some("bios.bin"));
        assert_eq!(data, b"firmware");
    }
    // The Day-0 host's file is pushed in place; a node's is staged, then deleted.
    assert_eq!(seen[0].0, file);
    assert!(seen[1].0.starts_with(&scratch));
    let run = scratch.join(&names(&scratch)[0]);
    assert!(names(&run).is_empty(), "{:?}", names(&run));

    o.dry_run = true;
    let rep = Runner::default()
        .run(&s.spec, &inventory(), &o)
        .await
        .unwrap();
    let Status::Planned(cmds) = &rep.steps[0].results[0].status else {
        panic!("{rep}");
    };
    assert!(cmds[0].starts_with("push file"), "{cmds:?}");
}

/// The names in `dir`, none if it is missing.
fn names(dir: &Path) -> Vec<std::ffi::OsString> {
    std::fs::read_dir(dir).map_or_else(
        |_| Vec::new(),
        |d| d.map(|e| e.unwrap().file_name()).collect(),
    )
}

#[tokio::test]
async fn a_dropped_run_removes_what_every_target_staged() {
    let d = tempfile::tempdir().unwrap();
    let fifo = d.path().join("fifo");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let s = spec(
        r#"
  steps:
    - name: p
      targets: { roles: [worker] }
      commands: [{ type: pushFile, src: "{{ vars.dir }}/fifo", artifact: "a:1" }]
"#,
    );
    let scratch = d.path().join("cache");
    let mut o = opts(d.path());
    o.file_pusher = Some(FilePusher {
        staging: Staging::new(scratch.clone()),
        push: Arc::new(|_, _, _| unreachable!("the copy never ends")),
    });
    let staged = async {
        while names(&scratch)
            .first()
            .map_or(0, |run| names(&scratch.join(run)).len())
            < 2
        {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    };
    let (runner, inventory) = (Runner::default(), inventory());
    tokio::select! {
        r = runner.run(&s.spec, &inventory, &o) => panic!("{r:?}"),
        () = staged => {}
    }
    drop(o);
    for _ in 0..200 {
        if names(&scratch).is_empty() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("left behind: {:?}", names(&scratch));
}

#[test]
fn push_file_is_checked() {
    let empty = spec(
        r#"
  steps: [{ name: p, commands: [{ type: pushFile, src: "", artifact: "a:1" }] }]
"#,
    );
    assert!(kiti_executor::validate_spec(&empty.spec).is_err());
    let unknown = r#"{ "type": "pushFile", "src": "x", "artifact": "a:1", "image": "a:1" }"#;
    assert!(serde_json::from_str::<kiti_api::v1alpha1::Command>(unknown).is_err());
}

#[tokio::test]
async fn command_when_skips_single_commands() {
    let d = tempfile::tempdir().unwrap();
    let s = spec(
        r#"
  steps:
    - name: mark
      targets: { roles: [worker] }
      commands:
        - { type: run, argv: [touch, "{{ vars.dir }}/all-{{ target }}"] }
        - type: run
          when: node.labels.gpu is defined
          argv: [touch, "{{ vars.dir }}/gpu-{{ target }}"]
        - type: put
          when: target == "w-2"
          dst: "{{ vars.dir }}/put-{{ target }}"
          content: x
"#,
    );
    let rep = Runner::default()
        .run(&s.spec, &inventory(), &opts(d.path()))
        .await
        .unwrap();
    assert!(rep.success(), "{rep}");
    for (f, want) in [
        ("all-w-1", true),
        ("all-w-2", true),
        ("gpu-w-1", true),
        ("gpu-w-2", false),
        ("put-w-1", false),
        ("put-w-2", true),
    ] {
        assert_eq!(exists(d.path(), f), want, "{f}");
    }
    // Dry run shows what is skipped; a bad expression fails the target.
    let dry = RunOptions {
        dry_run: true,
        ..opts(d.path())
    };
    let rep = Runner::default()
        .run(&s.spec, &inventory(), &dry)
        .await
        .unwrap();
    let Status::Planned(cmds) = &rep.steps[0].results[1].status else {
        panic!("{rep}");
    };
    assert_eq!(cmds[1], "skipped command 2 (when)", "{cmds:?}");
    let bad = spec(
        "  steps:\n    - name: b\n      targets: { day0: true }\n      commands: [{ type: run, when: 'node.', argv: ['true'] }]\n",
    );
    let rep = Runner::default()
        .run(&bad.spec, &inventory(), &opts(d.path()))
        .await
        .unwrap();
    assert!(!rep.success(), "{rep}");
}

#[tokio::test]
async fn nodes_left_out_may_be_named() {
    let mut inv = inventory();
    let s = spec(
        "  steps:\n    - name: s\n      targets: {nodes: [cp-1, w-1], excludeRoles: [worker]}\n      \
         commands:\n        - {type: run, argv: ['true']}\n",
    );
    let nodes: Vec<_> = inv.nodes.iter().filter_map(|t| t.node.clone()).collect();
    let selected = kiti_executor::selected_nodes(&s.spec, &nodes).unwrap();
    assert_eq!(selected, ["cp-1".to_owned()].into());
    inv.nodes.retain(|t| selected.contains(&t.name));
    inv.left_out = ["w-1".to_owned(), "w-2".to_owned()].into();
    let report = Runner::default()
        .run(&s.spec, &inv, &RunOptions::default())
        .await
        .unwrap();
    assert!(report.success(), "{report}");
}

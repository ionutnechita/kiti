// SPDX-License-Identifier: Apache-2.0
//! Integration tests against a real Docker/Podman daemon.
//!
//! Run with `KITI_TEST_CONTAINER=1 cargo test -p kiti-container`; without
//! the variable they pass trivially so CI without a daemon stays green.

use std::time::Duration;

use kiti_container::{
    ContainerError, ContainerSpec, ContainerStatus, EnsureOutcome, HealthStatus, Healthcheck,
    Network, PullPolicy, RecreateReason, RestartPolicy, Runtime, RuntimePreference,
};

const IMAGE: &str = "docker.io/library/busybox:1.37";

fn enabled() -> bool {
    let on = std::env::var("KITI_TEST_CONTAINER").is_ok_and(|v| v == "1");
    if !on {
        eprintln!("skipping: set KITI_TEST_CONTAINER=1 to run container integration tests");
    }
    on
}

struct Names {
    main: String,
    unhealthy: String,
    exits: String,
    network: String,
    workspace: String,
    tagged: String,
    unreachable: String,
}

impl Names {
    fn new() -> Self {
        let pid = std::process::id();
        Self {
            main: format!("kiti-test-{pid}"),
            unhealthy: format!("kiti-test-{pid}-unhealthy"),
            exits: format!("kiti-test-{pid}-exits"),
            network: format!("kiti-test-net-{pid}"),
            workspace: format!("kiti-test-ws-{pid}"),
            tagged: format!("kiti-test-{pid}/busybox:tagged"),
            unreachable: format!("127.0.0.1:1/kiti-test-{pid}:push"),
        }
    }
}

async fn cleanup(rt: &Runtime, n: &Names) {
    for c in [&n.main, &n.unhealthy, &n.exits] {
        if let Err(e) = rt.remove(c, true).await {
            eprintln!("cleanup {c}: {e}");
        }
    }
    let docker = bollard::Docker::connect_with_defaults().ok();
    if let Some(d) = docker {
        let _ = d.remove_network(&n.network).await;
        for img in [&n.tagged, &n.unreachable] {
            let opts = None::<bollard::query_parameters::RemoveImageOptions>;
            let _ = d.remove_image(img, opts, None).await;
        }
    }
}

fn sleeper(n: &Names) -> ContainerSpec {
    ContainerSpec::new(&n.main, IMAGE, &n.workspace)
        .cmd(["sh", "-c", "echo hello-kiti; exec sleep 300"])
        .tmpfs("/tmp")
        .label("test", "kiti-container")
        .healthcheck(
            Healthcheck::cmd(["true"])
                .interval(Duration::from_secs(1))
                .timeout(Duration::from_secs(1))
                .retries(3),
        )
}

async fn scenario(rt: Runtime, n: Names) {
    // Images.
    rt.ensure_image(IMAGE, PullPolicy::IfNotPresent, None)
        .await
        .unwrap();
    rt.ensure_image(IMAGE, PullPolicy::Never, None)
        .await
        .unwrap();
    let missing = rt
        .ensure_image(
            "docker.io/library/kiti-does-not-exist:0",
            PullPolicy::Never,
            None,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(missing, ContainerError::ImageMissing { .. }),
        "{missing}"
    );
    let pull_err = rt
        .ensure_image(
            "docker.io/library/kiti-does-not-exist:0",
            PullPolicy::Always,
            None,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(pull_err, ContainerError::Pull { .. }),
        "{pull_err}"
    );

    // Create, idempotency, health, logs.
    let spec = sleeper(&n);
    assert_eq!(
        rt.ensure_running(&spec).await.unwrap(),
        EnsureOutcome::Created
    );
    assert_eq!(
        rt.ensure_running(&spec).await.unwrap(),
        EnsureOutcome::Unchanged
    );
    rt.wait_healthy(&n.main, Duration::from_secs(30))
        .await
        .unwrap();
    let st = rt.inspect_state(&n.main).await.unwrap();
    assert_eq!(st.status, ContainerStatus::Running);
    assert_eq!(st.health, Some(HealthStatus::Healthy));
    let logs = rt.logs_tail(&n.main, 10).await.unwrap();
    assert!(logs.contains("hello-kiti"), "{logs:?}");

    // Secure defaults actually applied by the daemon.
    let docker = bollard::Docker::connect_with_defaults().unwrap();
    let inspected = docker.inspect_container(&n.main, None).await.unwrap();
    let hc = inspected.host_config.unwrap();
    assert_eq!(hc.readonly_rootfs, Some(true));
    assert_eq!(hc.cap_drop.as_deref(), Some(&["ALL".to_owned()][..]));
    assert_eq!(hc.privileged, Some(false));

    // Listing.
    let listed = rt.list_managed(&n.workspace).await.unwrap();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].name, n.main);
    assert_eq!(
        listed[0].spec_hash.as_deref(),
        Some(spec.spec_hash().as_str())
    );
    let foreign = rt
        .list_managed("kiti-test-no-such-workspace")
        .await
        .unwrap();
    assert_eq!(foreign.len(), 0, "{foreign:?}");

    // Another workspace may not take over the container.
    let foreign = ContainerSpec::new(&n.main, IMAGE, "someone-else");
    let err = rt.ensure_running(&foreign).await.unwrap_err();
    assert!(matches!(err, ContainerError::NotManaged { .. }), "{err}");

    // Spec change → recreate.
    let changed = sleeper(&n).env("KITI_TEST", "secret-value");
    match rt.ensure_running(&changed).await.unwrap() {
        EnsureOutcome::Recreated(RecreateReason::SpecChanged { old, new }) => {
            assert_eq!(old.as_deref(), Some(spec.spec_hash().as_str()));
            assert_eq!(new, changed.spec_hash());
        }
        other => panic!("expected recreate, got {other:?}"),
    }
    assert_eq!(
        rt.ensure_running(&changed).await.unwrap(),
        EnsureOutcome::Unchanged
    );

    // Stop → Started.
    rt.stop(&n.main, Duration::from_secs(1)).await.unwrap();
    rt.stop(&n.main, Duration::from_secs(1)).await.unwrap();
    assert_eq!(
        rt.inspect_state(&n.main).await.unwrap().status,
        ContainerStatus::Exited
    );
    assert_eq!(
        rt.ensure_running(&changed).await.unwrap(),
        EnsureOutcome::Started
    );
    rt.wait_healthy(&n.main, Duration::from_secs(30))
        .await
        .unwrap();

    // Unhealthy on a named (auto-created) network fails fast with logs.
    let unhealthy = ContainerSpec::new(&n.unhealthy, IMAGE, &n.workspace)
        .cmd(["sh", "-c", "echo about-to-fail; exec sleep 300"])
        .network_mode(Network::Named(n.network.clone()))
        .healthcheck(
            Healthcheck::cmd(["false"])
                .interval(Duration::from_secs(1))
                .timeout(Duration::from_secs(1))
                .retries(1),
        );
    assert_eq!(
        rt.ensure_running(&unhealthy).await.unwrap(),
        EnsureOutcome::Created
    );
    let err = rt
        .wait_healthy(&n.unhealthy, Duration::from_secs(30))
        .await
        .unwrap_err();
    match &err {
        ContainerError::Unhealthy { logs, .. } => assert!(logs.contains("about-to-fail")),
        other => panic!("expected unhealthy, got {other}"),
    }

    // A container that exits is reported with its exit code and logs.
    let exits = ContainerSpec::new(&n.exits, IMAGE, &n.workspace)
        .cmd(["sh", "-c", "echo bye; exit 3"])
        .restart(RestartPolicy::No);
    rt.ensure_running(&exits).await.unwrap();
    let err = rt
        .wait_healthy(&n.exits, Duration::from_secs(30))
        .await
        .unwrap_err();
    match &err {
        ContainerError::Exited {
            exit_code, logs, ..
        } => {
            assert_eq!(*exit_code, Some(3));
            assert!(logs.contains("bye"), "{logs:?}");
        }
        other => panic!("expected exited, got {other}"),
    }

    // An exited container is reported as such even with a zero timeout.
    let slow = rt.wait_healthy(&n.exits, Duration::ZERO).await.unwrap_err();
    assert!(matches!(slow, ContainerError::Exited { .. }));

    // Tag and push (push to an unreachable registry must surface an error).
    rt.tag(IMAGE, &n.tagged).await.unwrap();
    rt.ensure_image(&n.tagged, PullPolicy::Never, None)
        .await
        .unwrap();
    rt.tag(IMAGE, &n.unreachable).await.unwrap();
    let err = rt.push(&n.unreachable, None).await.unwrap_err();
    assert!(matches!(err, ContainerError::Push { .. }), "{err}");

    // Removal is idempotent.
    for c in [&n.main, &n.unhealthy, &n.exits] {
        rt.remove(c, true).await.unwrap();
        rt.remove(c, true).await.unwrap();
    }
    let err = rt.inspect_state(&n.main).await.unwrap_err();
    assert!(matches!(err, ContainerError::NotFound { .. }), "{err}");
    let left = rt.list_managed(&n.workspace).await.unwrap();
    assert_eq!(left.len(), 0, "{left:?}");
}

#[tokio::test]
async fn container_lifecycle() {
    if !enabled() {
        return;
    }
    let rt = Runtime::connect(RuntimePreference::Auto).await.unwrap();
    eprintln!(
        "runtime: {} {} at {}",
        rt.kind(),
        rt.version(),
        rt.endpoint()
    );
    let names = Names::new();
    cleanup(&rt, &names).await;

    // Run the scenario in its own task so a failed assertion still cleans up.
    let result = tokio::spawn(scenario(rt.clone(), Names::new())).await;
    cleanup(&rt, &names).await;
    if let Err(e) = result {
        std::panic::resume_unwind(e.into_panic());
    }
}

#[tokio::test]
async fn refuses_unmanaged_containers() {
    if !enabled() {
        return;
    }
    let rt = Runtime::connect(RuntimePreference::Auto).await.unwrap();
    rt.ensure_image(IMAGE, PullPolicy::IfNotPresent, None)
        .await
        .unwrap();
    let name = format!("kiti-test-{}-foreign", std::process::id());
    let docker = bollard::Docker::connect_with_defaults().unwrap();
    let body = bollard::models::ContainerCreateBody {
        image: Some(IMAGE.into()),
        cmd: Some(vec!["true".into()]),
        ..Default::default()
    };
    let opts = bollard::query_parameters::CreateContainerOptionsBuilder::new()
        .name(&name)
        .build();
    docker.create_container(Some(opts), body).await.unwrap();

    let stop = rt.stop(&name, Duration::from_secs(1)).await;
    let remove = rt.remove(&name, true).await;
    let ensure = rt
        .ensure_running(&ContainerSpec::new(&name, IMAGE, "ws"))
        .await;

    let rm = bollard::query_parameters::RemoveContainerOptionsBuilder::new()
        .force(true)
        .build();
    docker.remove_container(&name, Some(rm)).await.unwrap();

    assert!(
        matches!(stop, Err(ContainerError::NotManaged { .. })),
        "{stop:?}"
    );
    assert!(
        matches!(remove, Err(ContainerError::NotManaged { .. })),
        "{remove:?}"
    );
    assert!(
        matches!(ensure, Err(ContainerError::NotManaged { .. })),
        "{ensure:?}"
    );
}

#[tokio::test]
async fn export_image_writes_a_docker_save_archive() {
    if !enabled() {
        return;
    }
    let rt = Runtime::connect(RuntimePreference::Auto).await.unwrap();
    rt.ensure_image(IMAGE, PullPolicy::IfNotPresent, None)
        .await
        .unwrap();
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("image.tar");
    let size = rt.export_image(IMAGE, &file).await.unwrap();
    let data = std::fs::read(&file).unwrap();
    assert_eq!(data.len() as u64, size);
    assert_eq!(&data[257..262], b"ustar", "a tar archive");
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let err = rt
        .export_image("kiti-test-surely-missing:0", &file)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            ContainerError::ImageMissing { .. } | ContainerError::Api { .. }
        ),
        "{err}"
    );
}

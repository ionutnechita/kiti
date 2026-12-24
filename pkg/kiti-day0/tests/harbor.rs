// SPDX-License-Identifier: Apache-2.0
//! End-to-end `init`/`deinit` with `backend: harbor` against real Docker.
//! Gated: set `KITI_TEST_HARBOR=1` (needs Docker, Compose >= 2.24 and network
//! access to pull the Harbor images; the first run takes a few minutes).
//! Also mirrors an image into Harbor (projects are created first) and reads
//! it back.

use kiti_config::Loader;
use kiti_day0::{Day0State, InitOptions, deinit, init};

const MIRRORED: &str = "docker.io/library/busybox:1.37";

fn enabled() -> bool {
    std::env::var_os("KITI_TEST_HARBOR").is_some_and(|v| v == "1")
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[tokio::test]
async fn harbor_init_is_idempotent_and_purge_leaves_nothing() {
    if !enabled() {
        eprintln!("skipped: set KITI_TEST_HARBOR=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let kit = dir.path().join("kit.yaml");
    let write_kit = move |port: u16| {
        std::fs::write(
            &kit,
            format!(
                "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: harbor-test}}\nspec:\n  \
                 host: {{address: 127.0.0.1, containerRuntime: docker}}\n  \
                 registry: {{backend: harbor, port: {port}}}\n  cluster: {{provider: kind}}\n"
            ),
        )
        .unwrap();
        Loader::new().load(&kit).unwrap()
    };
    let loaded = std::sync::Arc::new(write_kit(free_port()));

    let root = dir.path().to_owned();
    let l = loaded.clone();
    let run = async move {
        let loaded = l;
        let first = init(&loaded, &InitOptions::default()).await.unwrap();
        assert_eq!(first.registry.backend, "harbor");
        assert_eq!(first.registry.action.as_deref(), Some("created"));
        assert!(first.registry.url.starts_with("https://127.0.0.1:"));

        let secrets = root.join(".kiti/secrets");
        let harbor_yml = root.join(".kiti/registry/harbor/harbor.yml");
        for f in [
            secrets.join("registry-password"),
            secrets.join("harbor-db-password"),
            harbor_yml.clone(),
        ] {
            assert_eq!(mode(&f), 0o600, "{}", f.display());
        }

        let second = init(&loaded, &InitOptions::default()).await.unwrap();
        assert_eq!(second.registry.action.as_deref(), Some("unchanged"));
        assert_eq!(first.ca_spki_sha256, second.ca_spki_sha256);

        let state = Day0State::load(&root.join(".kiti/run")).unwrap().unwrap();
        assert!(state.registry.starts_with("127.0.0.1:"));
        assert_eq!(state.registry_username, "admin");

        // Mirroring creates the per-source project, then pushes; the image
        // reads back with the source digest (twice: the second is a no-op).
        let access = kiti_day0::registry_access(&loaded).unwrap();
        let client = kiti_day0::oci_client(&access).unwrap();
        let images = std::collections::BTreeSet::from([MIRRORED.to_owned()]);
        let first = kiti_day0::mirror_images(&client, &access, &images)
            .await
            .unwrap();
        assert_eq!(first.len(), 1);
        assert!(
            first[0]
                .target
                .starts_with(&format!("{}/docker.io/library/busybox", access.host))
        );
        let again = kiti_day0::mirror_images(&client, &access, &images)
            .await
            .unwrap();
        assert!(again[0].up_to_date, "{again:?}");
        let target = kiti_oci::Reference::parse(&first[0].target).unwrap();
        let m = client.get_manifest(&target).await.unwrap();
        assert_eq!(m.digest.to_string(), first[0].digest);
        let src = client
            .head_manifest(&kiti_oci::Reference::parse(MIRRORED).unwrap())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(src.digest.unwrap(), m.digest);

        // A changed port re-renders the project and moves the listener.
        let port = free_port();
        let moved = init(&write_kit(port), &InitOptions::default())
            .await
            .unwrap();
        assert_eq!(
            moved.registry.action.as_deref(),
            Some("recreated (configuration changed)")
        );
        assert_eq!(moved.registry.url, format!("https://127.0.0.1:{port}"));
    };
    let outcome = tokio::spawn(run).await;

    let report = deinit(&loaded, true).await.unwrap();
    assert!(report.purged.is_some());
    assert!(!dir.path().join(".kiti").exists());
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
    assert_eq!(report.removed_containers.len(), 9, "{report:?}");
}

#[cfg(unix)]
fn mode(p: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[cfg(not(unix))]
fn mode(_: &std::path::Path) -> u32 {
    0o600
}

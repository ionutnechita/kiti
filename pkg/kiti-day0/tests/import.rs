// SPDX-License-Identifier: Apache-2.0
//! `docker save` output imported into a real zot registry.
//! Gated: set `KITI_TEST_CONTAINER=1` (needs Docker and network access to
//! pull the registry image and `alpine:3.22`).

use std::process::Command;

use kiti_config::Loader;
use kiti_day0::{ImportOptions, InitOptions, deinit, import_archives, init};

fn enabled() -> bool {
    std::env::var_os("KITI_TEST_CONTAINER").is_some_and(|v| v == "1")
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn docker(args: &[&str]) {
    let out = Command::new("docker").args(args).output().unwrap();
    assert!(
        out.status.success(),
        "docker {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test]
async fn docker_save_tarball_lands_where_nodes_pull_it() {
    if !enabled() {
        eprintln!("skipped: set KITI_TEST_CONTAINER=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let kit = dir.path().join("kit.yaml");
    std::fs::write(
        &kit,
        format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: import-test}}\nspec:\n  \
             host: {{address: 127.0.0.1, containerRuntime: docker}}\n  registry: {{port: {}}}\n  \
             cluster: {{provider: kind}}\n",
            free_port()
        ),
    )
    .unwrap();
    let loaded = std::sync::Arc::new(Loader::new().load(&kit).unwrap());
    let tar = dir.path().join("alpine.tar");
    let l = loaded.clone();
    let t = tar.clone();
    let run = async move {
        let loaded = l;
        init(&loaded, &InitOptions::default()).await.unwrap();
        docker(&["pull", "-q", "alpine:3.22"]);
        docker(&["save", "-o", t.to_str().unwrap(), "alpine:3.22"]);
        let access = kiti_day0::registry_access(&loaded).unwrap();
        let files = vec![t.clone()];
        let first = import_archives(&loaded, &access, &files, &ImportOptions::default())
            .await
            .unwrap();
        assert_eq!(first.len(), 1, "{first:?}");
        let img = &first[0];
        assert_eq!(img.source, "docker.io/library/alpine:3.22");
        assert_eq!(
            img.target,
            format!("{}/docker.io/library/alpine:3.22", access.host)
        );
        assert!(img.bytes_uploaded > 0);
        // Pull it back by tag: same digest.
        let client = kiti_day0::oci_client(&access).unwrap();
        let m = client
            .get_manifest(&kiti_oci::Reference::parse(&img.target).unwrap())
            .await
            .unwrap();
        assert_eq!(m.digest.to_string(), img.digest);
        // Idempotent: nothing uploaded the second time.
        let again = import_archives(&loaded, &access, &files, &ImportOptions::default())
            .await
            .unwrap();
        assert_eq!(again[0].bytes_uploaded, 0);
        assert_eq!(again[0].digest, img.digest);
    };
    let outcome = tokio::spawn(run).await;
    deinit(&loaded, true).await.unwrap();
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
}

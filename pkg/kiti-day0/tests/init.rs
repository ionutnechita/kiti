// SPDX-License-Identifier: Apache-2.0
//! End-to-end `init`/`deinit` against a real container runtime.
//! Gated: set `KITI_TEST_CONTAINER=1` (needs Docker or Podman and network
//! access to pull the registry image).

use kiti_config::Loader;
use kiti_day0::{Day0State, InitOptions, deinit, init};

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

#[tokio::test]
async fn init_is_idempotent_and_deinit_cleans_up() {
    if !enabled() {
        eprintln!("skipped: set KITI_TEST_CONTAINER=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let kit = dir.path().join("kit.yaml");
    std::fs::write(
        &kit,
        format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: day0-test}}\nspec:\n  \
             host: {{address: 127.0.0.1}}\n  registry: {{port: {}}}\n  cluster: {{provider: kind}}\n",
            free_port()
        ),
    )
    .unwrap();
    let loaded = Loader::new().load(&kit).unwrap();

    let loaded = std::sync::Arc::new(loaded);
    let root = dir.path().to_owned();
    let l = loaded.clone();
    let run = async move {
        let loaded = l;
        let first = init(&loaded, &InitOptions::default()).await.unwrap();
        assert_eq!(first.registry.action.as_deref(), Some("created"));
        assert!(
            first
                .registry
                .password_file
                .as_ref()
                .is_some_and(|p| p.exists())
        );

        let second = init(&loaded, &InitOptions::default()).await.unwrap();
        assert_eq!(second.registry.action.as_deref(), Some("unchanged"));
        assert_eq!(first.ca_spki_sha256, second.ca_spki_sha256);

        // Interrupted between the new certificate and the restart: the next
        // run restarts, once.
        let pki = kiti_pki::Pki::open(root.join(".kiti/pki"));
        pki.rotate_leaves().unwrap();
        let ca = pki.load_ca().unwrap().unwrap();
        let mut opts = kiti_pki::LeafOptions::new("kiti registry", kiti_pki::Usage::ServerAuth)
            .ip("127.0.0.1".parse().unwrap())
            .ip("::1".parse().unwrap())
            .dns("localhost");
        opts.organization = Some("day0-test".into());
        pki.ensure_leaf(&ca, "registry", &opts).unwrap();
        for want in ["started", "unchanged"] {
            let r = init(&loaded, &InitOptions::default()).await.unwrap();
            assert_eq!(r.registry.action.as_deref(), Some(want));
        }

        let state = Day0State::load(&root.join(".kiti/run")).unwrap().unwrap();
        assert_eq!(state.kit, "day0-test");
        assert!(state.registry.starts_with("127.0.0.1:"));
    };
    let outcome = tokio::spawn(run).await;

    let report = deinit(&loaded, true).await.unwrap();
    assert!(report.purged.is_some());
    assert!(!dir.path().join(".kiti").exists());
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
    assert_eq!(report.removed_containers.len(), 1);
}

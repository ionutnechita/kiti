// SPDX-License-Identifier: Apache-2.0
//! The record of the registries the nodes know
//! (`.kiti/run/node-registries.json`) over a cluster's life.

use std::path::Path;

use kiti_cluster::Options;

fn kit(dir: &Path, provider: &str) -> kiti_config::LoadedKit {
    let write = |rel: &str, text: &str| {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    write("pw", "secret\n");
    write(
        "kit.yaml",
        &format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: t}}\nspec:\n  \
             cluster: {{provider: {provider}}}\n  \
             registry: {{backend: external, url: 'https://registry.example:443', username: u, \
             password: {{file: pw}}}}\n"
        ),
    );
    write(
        ".kiti/run/day0.json",
        r#"{"kit": "t", "workspaceId": "x", "hostAddress": "10.0.0.1", "caSpkiSha256": "",
            "registry": "registry.example:443", "registryUsername": "u"}"#,
    );
    write(
        ".kiti/run/mirrored-registries.json",
        r#"["docker.io", "nvcr.io"]"#,
    );
    kiti_config::Loader::new()
        .load(&dir.join("kit.yaml"))
        .unwrap()
}

#[tokio::test]
async fn rke2_stays_pending_until_the_cluster_is_built_again() {
    let d = tempfile::tempdir().unwrap();
    let loaded = kit(d.path(), "rke2");
    let sync = || kiti_cluster::sync_registry_mirrors(&loaded, Options::default());
    // No cluster yet: nothing to tell.
    assert!(sync().await.unwrap().is_none());
    std::fs::write(kiti_cluster::kubeconfig_path(&loaded), "").unwrap();
    for _ in 0..2 {
        let s = sync().await.unwrap().unwrap();
        assert_eq!(s.registries, ["nvcr.io"]);
        assert!(s.pending.is_some() && s.nodes.is_empty());
    }
    kiti_day0::registry_access(&loaded)
        .unwrap()
        .record_node_registries()
        .unwrap();
    assert!(sync().await.unwrap().is_none());
}

#[tokio::test]
async fn building_and_removing_forget_the_record_first() {
    let d = tempfile::tempdir().unwrap();
    let loaded = kit(d.path(), "rke2");
    let record = d.path().join(".kiti/run/node-registries.json");
    // The kit has no nodes, so the build fails.
    std::fs::write(&record, r#"["nvcr.io"]"#).unwrap();
    let built = Box::pin(kiti_cluster::build(&loaded, Options::default())).await;
    assert!(built.is_err());
    assert!(!record.exists(), "build");

    std::fs::write(&record, r#"["nvcr.io"]"#).unwrap();
    let _ = Box::pin(kiti_cluster::remove(&loaded, &[], Options::default())).await;
    assert!(!record.exists(), "remove");
}

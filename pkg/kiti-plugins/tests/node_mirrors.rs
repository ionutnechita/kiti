// SPDX-License-Identifier: Apache-2.0
//! Registries first mirrored after the cluster was built reach its nodes.

use std::path::Path;

use kiti_plugins::with_node_mirrors;

fn write(dir: &Path, rel: &str, text: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

#[tokio::test]
async fn a_registry_recorded_by_a_failed_step_reaches_the_nodes_on_retry() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pw", "secret\n");
    write(
        d.path(),
        "kit.yaml",
        "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: t}\nspec:\n  \
         cluster: {provider: kind}\n  \
         registry: {backend: external, url: 'https://registry.example:443', username: u, \
         password: {file: pw}}\n",
    );
    write(
        d.path(),
        ".kiti/run/day0.json",
        r#"{"kit": "t", "workspaceId": "x", "hostAddress": "10.0.0.1", "caSpkiSha256": "",
            "registry": "registry.example:443", "registryUsername": "u"}"#,
    );
    // The mirror configuration a built KIND cluster mounts.
    let certs_d = d.path().join(".kiti/run/kind/certs.d");
    std::fs::create_dir_all(&certs_d).unwrap();
    let loaded = kiti_config::Loader::new()
        .load(&d.path().join("kit.yaml"))
        .unwrap();
    let hosts = certs_d.join("nvcr.io/hosts.toml");

    // The registry is recorded, then a copy fails (or kiti is killed).
    let step = async {
        write(
            d.path(),
            ".kiti/run/mirrored-registries.json",
            r#"["docker.io", "nvcr.io"]"#,
        );
        Err::<(), _>("copy failed")
    };
    assert!(with_node_mirrors(&loaded, step).await.is_err());
    // The retry records nothing new.
    with_node_mirrors(&loaded, async { Ok::<_, String>(()) })
        .await
        .unwrap();
    assert!(hosts.exists());

    // Delivered once: a later step does not touch the nodes again.
    std::fs::remove_file(&hosts).unwrap();
    with_node_mirrors(&loaded, async { Ok::<_, String>(()) })
        .await
        .unwrap();
    assert!(!hosts.exists());
}

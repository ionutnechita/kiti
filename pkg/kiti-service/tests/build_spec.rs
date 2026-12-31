// SPDX-License-Identifier: Apache-2.0
//! A service's executor `build` spec runs before the cluster exists: only
//! the nodes it selects are connected to.

use std::path::Path;

use kiti_config::{LoadedKit, Loader};
use kiti_nodes::UnknownHosts;

/// A kit with two nodes at `address`, and a service whose `build` spec has
/// `targets`.
fn kit(dir: &Path, address: std::net::SocketAddr, targets: &str) -> LoadedKit {
    let write = |f: &str, text: String| std::fs::write(dir.join(f), text).unwrap();
    write(
        "spec.yaml",
        format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Executor\nmetadata: {{name: prepare}}\nspec:\n  \
             steps:\n    - name: mark\n      targets: {targets}\n      commands:\n        \
             - {{type: run, argv: [touch, '{}']}}\n",
            dir.join("ran").display()
        ),
    );
    write(
        "catalog.yaml",
        "apiVersion: kiti.dev/v1alpha1\nkind: ServiceCatalog\nmetadata: {name: t}\nspec:\n  \
         services:\n    - {name: app, version: '1', namespace: a, executor: {build: spec.yaml}}\n"
            .into(),
    );
    let node = |name: &str, role: &str| {
        format!(
            "    - {{name: {name}, address: {}, roles: [{role}], \
             ssh: {{user: u, port: {}, password: {{value: x}}, hostKey: 'ssh-ed25519 AAAA'}}}}\n",
            address.ip(),
            address.port()
        )
    };
    write(
        "kit.yaml",
        format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: t}}\nspec:\n  \
             cluster: {{provider: rke2}}\n  \
             registry: {{backend: external, url: 'https://registry.example:443'}}\n  \
             nodes:\n{}{}  \
             services:\n    catalogs: [catalog.yaml]\n    selected: [{{name: app}}]\n",
            node("cp", "control-plane"),
            node("w", "worker"),
        ),
    );
    std::fs::create_dir_all(dir.join(".kiti/secrets")).unwrap();
    Loader::new().load(&dir.join("kit.yaml")).unwrap()
}

/// Runs `service build`; whether it worked, and how many SSH connections it
/// tried.
async fn build(targets: &str) -> (Result<(), String>, usize, bool) {
    let d = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let loaded = kit(d.path(), listener.local_addr().unwrap(), targets);
    let count = std::sync::atomic::AtomicUsize::new(0);
    let accept = async {
        loop {
            // Dropped at once: no node of this kit can be used.
            listener.accept().await.unwrap();
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    };
    let result = tokio::select! {
        r = Box::pin(kiti_service::build(&loaded, None, UnknownHosts::Reject)) =>
            r.map(drop).map_err(|e| e.to_string()),
        () = accept => unreachable!(),
    };
    (result, count.into_inner(), d.path().join("ran").exists())
}

#[tokio::test]
async fn a_day0_spec_connects_to_no_node() {
    let (result, connections, ran) = build("{day0: true}").await;
    assert_eq!((result, connections, ran), (Ok(()), 0, true));
}

#[tokio::test]
async fn only_selected_nodes_are_connected_to() {
    let (result, connections, ran) = build("{roles: [worker]}").await;
    assert!(result.is_err() && !ran);
    assert_eq!(connections, 1);
}

#[tokio::test]
async fn selector_errors_come_before_any_connection() {
    // `w` is in the kit, but the step excludes it again.
    for (targets, want) in [
        ("{nodes: [w], excludeRoles: [worker]}", "selects no target"),
        ("{nodes: [nope]}", "unknown node `nope`"),
    ] {
        let (result, connections, _) = build(targets).await;
        let e = result.unwrap_err();
        assert!(e.contains(want), "{e}");
        assert_eq!(connections, 0, "{targets}");
    }
}

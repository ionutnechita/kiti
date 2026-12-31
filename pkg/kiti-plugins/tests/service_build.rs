// SPDX-License-Identifier: Apache-2.0
//! `service.build` with a `build` spec that runs on a node: it can be the
//! first step that connects to the node.

use std::path::Path;
use std::sync::Arc;

use kiti_core::Workspace;
use kiti_workflow::RunOptions;
use russh::keys::{Algorithm, PrivateKey};
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId};

/// `HOME` of the copy of this test that connects.
const INNER: &str = "KITI_TEST_NODE_HOME";

/// Accepts any password; every command succeeds without running.
struct Node;

impl server::Handler for Node {
    type Error = russh::Error;

    async fn auth_password(&mut self, _: &str, _: &str) -> Result<Auth, Self::Error> {
        Ok(Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        _: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        id: ChannelId,
        _: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(id)?;
        session.exit_status_request(id, 0)?;
        session.eof(id)?;
        session.close(id)
    }
}

async fn node() -> u16 {
    let mut config = server::Config::default();
    config.keys = vec![PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap()];
    let config = Arc::new(config);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let config = Arc::clone(&config);
            tokio::spawn(async move {
                if let Ok(session) = server::run_stream(config, tcp, Node).await {
                    let _ = session.await;
                }
            });
        }
    });
    port
}

fn write_kit(dir: &Path, port: u16) {
    for (file, text) in [
        (
            "spec.yaml",
            "apiVersion: kiti.dev/v1alpha1\nkind: Executor\nmetadata: {name: prepare}\nspec:\n  \
             steps:\n    - name: mark\n      targets: {nodes: [cp]}\n      commands:\n        \
             - {type: run, argv: ['true']}\n"
                .to_owned(),
        ),
        (
            "catalog.yaml",
            "apiVersion: kiti.dev/v1alpha1\nkind: ServiceCatalog\nmetadata: {name: t}\nspec:\n  \
             services:\n    \
             - {name: app, version: '1', namespace: a, executor: {build: spec.yaml}}\n"
                .to_owned(),
        ),
        (
            "kit.yaml",
            format!(
                "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: t}}\nspec:\n  \
                 cluster: {{provider: rke2}}\n  \
                 registry: {{backend: external, url: 'https://registry.example:443'}}\n  \
                 nodes:\n    - {{name: cp, address: 127.0.0.1, roles: [control-plane], \
                 ssh: {{user: u, port: {port}, password: {{value: x}}}}}}\n  \
                 services:\n    catalogs: [catalog.yaml]\n    selected: [{{name: app}}]\n"
            ),
        ),
    ] {
        std::fs::write(dir.join(file), text).unwrap();
    }
    std::fs::create_dir_all(dir.join(".kiti/secrets")).unwrap();
}

#[test]
fn unknown_host_keys_are_accepted_only_when_asked() {
    if let Some(home) = std::env::var_os(INNER) {
        return build_twice(Path::new(&home));
    }
    let home = tempfile::tempdir().unwrap();
    // The test runs itself again: `HOME` cannot be changed safely here.
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "unknown_host_keys_are_accepted_only_when_asked"])
        .env("HOME", home.path())
        .env(INNER, home.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[tokio::main(flavor = "current_thread")]
async fn build_twice(home: &Path) {
    let d = tempfile::tempdir().unwrap();
    write_kit(d.path(), node().await);
    let known_hosts = home.join(".ssh/known_hosts");
    let registry = kiti_plugins::builtin();
    for (input, accepted) in [
        ("", false),
        ("      with: {acceptNewHostKeys: true}\n", true),
        // Recorded by the step before.
        ("", true),
    ] {
        let file = d.path().join("wf.yaml");
        std::fs::write(
            &file,
            format!(
                "apiVersion: kiti.dev/v1alpha1\nkind: Workflow\nmetadata: {{name: w}}\nspec:\n  \
                 steps:\n    - id: mirror\n      uses: service.build\n{input}"
            ),
        )
        .unwrap();
        let workflow = kiti_workflow::load(&file, &registry).unwrap();
        let mut opts = RunOptions::new(Workspace::new(d.path()));
        opts.kit = Some(Arc::new(
            kiti_config::Loader::new()
                .load(&d.path().join("kit.yaml"))
                .unwrap(),
        ));
        let report = Box::pin(kiti_workflow::run(&workflow, &registry, &opts))
            .await
            .unwrap();
        assert_eq!(report.success(), accepted, "{input}: {report}");
        assert_eq!(known_hosts.exists(), accepted, "{input}");
        if !accepted {
            let text = report.to_string();
            assert!(text.contains("host key verification failed"), "{text}");
        }
    }
}

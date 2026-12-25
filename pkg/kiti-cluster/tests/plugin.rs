// SPDX-License-Identifier: Apache-2.0
//! `provider: plugin` against a small `/bin/sh` cluster plugin.

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use kiti_nodes::ClusterOutcome;
use sha2::{Digest as _, Sha256};

const DESCRIBE: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"protocol":1,"plugins":[{"name":"acme.build"},{"name":"acme.remove"}]}}"#;
const BUILT: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"kubeconfig":"apiVersion: v1\nkind: Config\n","version":"v1.35.1"}}"#;
const REMOVED: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"removed":true}}"#;

/// Answers `describe`, and `run` for `acme.build` / `acme.remove`; every
/// `run` request is saved in the call's working directory.
fn write_plugin(dir: &Path) -> String {
    let text = format!(
        "#!/bin/sh\nwhile IFS= read -r line; do\n  case \"$line\" in\n    \
         *'\"describe\"'*) printf '%s\\n' '{DESCRIBE}' ;;\n    \
         *'\"acme.build\"'*) printf '%s\\n' \"$line\" > request.json; printf '%s\\n' '{BUILT}' ;;\n    \
         *'\"acme.remove\"'*) printf '%s\\n' \"$line\" > request.json; printf '%s\\n' '{REMOVED}' ;;\n  \
         esac\ndone\n"
    );
    let path = dir.join("cluster.sh");
    std::fs::write(&path, &text).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    hex::encode(Sha256::digest(text.as_bytes()))
}

fn kit(dir: &Path, sha: &str) -> kiti_config::LoadedKit {
    let p = dir.join("kit.yaml");
    std::fs::write(
        &p,
        format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: plug}}\nspec:\n  \
             cluster: {{provider: plugin, path: cluster.sh, sha256: {sha}, namespace: acme, \
             config: {{region: edge-1, token: {{env: ACME_TOKEN}}}}}}\n  \
             nodes:\n    - {{name: n1, address: 10.0.0.1, roles: [control-plane]}}\n"
        ),
    )
    .unwrap();
    kiti_config::Loader::new().load(&p).unwrap()
}

fn request(dir: &Path, method: &str) -> serde_json::Value {
    let p = dir
        .join(".kiti/run/plugins/cluster")
        .join(method)
        .join("request.json");
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

#[tokio::test]
async fn build_join_and_remove_through_the_plugin() {
    let d = tempfile::tempdir().unwrap();
    let sha = write_plugin(d.path());
    let loaded = kit(d.path(), &sha);
    assert!(
        kiti_config::validate(&loaded.kit)
            .iter()
            .all(|f| !f.code.starts_with("plugin.")),
        "valid plugin cluster"
    );
    let opts = kiti_cluster::Options::default();

    let r = kiti_cluster::build(&loaded, opts).await.unwrap();
    assert_eq!(r.provider, "plugin");
    assert_eq!(r.outcome, ClusterOutcome::Created);
    assert_eq!(r.version, "v1.35.1");
    let kc = kiti_cluster::kubeconfig_path(&loaded);
    assert_eq!(
        std::fs::read_to_string(&kc).unwrap(),
        "apiVersion: v1\nkind: Config\n"
    );
    assert_eq!(
        std::fs::metadata(&kc).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let req = request(d.path(), "build");
    assert_eq!(req["params"]["input"]["config"]["region"], "edge-1");
    // Secrets go as references, never as values.
    assert_eq!(
        req["params"]["input"]["config"]["token"]["env"],
        "ACME_TOKEN"
    );
    assert_eq!(req["params"]["input"]["nodes"], serde_json::json!([]));
    assert_eq!(req["params"]["context"]["kit"]["metadata"]["name"], "plug");

    let r = kiti_cluster::build(&loaded, opts).await.unwrap();
    assert_eq!(r.outcome, ClusterOutcome::Unchanged);
    kiti_cluster::join(&loaded, &["n1".into()], opts)
        .await
        .unwrap();
    assert_eq!(
        request(d.path(), "build")["params"]["input"]["nodes"],
        serde_json::json!(["n1"])
    );

    let r = kiti_cluster::remove(&loaded, &[], opts).await.unwrap();
    assert_eq!(r.outcome, ClusterOutcome::Removed);
    assert!(!kc.exists());
    assert!(
        kiti_cluster::fetch(&loaded).await.is_err(),
        "no download-only"
    );
}

#[tokio::test]
async fn a_changed_plugin_is_refused() {
    let d = tempfile::tempdir().unwrap();
    write_plugin(d.path());
    let loaded = kit(d.path(), &"0".repeat(64));
    let e = kiti_cluster::build(&loaded, kiti_cluster::Options::default())
        .await
        .unwrap_err();
    assert!(
        matches!(e, kiti_cluster::ClusterError::PluginExecutable(_)),
        "{e:?}"
    );
    assert!(!kiti_cluster::kubeconfig_path(&loaded).exists());
}

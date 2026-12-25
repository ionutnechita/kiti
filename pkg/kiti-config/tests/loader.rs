// SPDX-License-Identifier: Apache-2.0
use std::path::{Path, PathBuf};

use kiti_api::v1alpha1::{Cluster, Role};
use kiti_config::{ConfigError, Loader, Severity, validate};

fn write(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, body).unwrap();
    p
}

const HEAD: &str = "apiVersion: kiti.dev/v1alpha1\nkind: Kit\n";

fn data_kits() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/kits")
}

#[test]
fn shipped_kits_load_without_errors() {
    let loader = Loader::new();
    let mut count = 0;
    for entry in std::fs::read_dir(data_kits()).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "yaml") {
            let loaded = loader
                .load(&path)
                .unwrap_or_else(|e| panic!("{}: {e:?}", path.display()));
            let errors: Vec<_> = validate(&loaded.kit)
                .into_iter()
                .filter(|f| f.severity == Severity::Error)
                .collect();
            assert!(errors.is_empty(), "{}: {errors:#?}", path.display());
            count += 1;
        }
    }
    assert!(count >= 3);
}

#[test]
fn layers_merge_and_disable_services() {
    let loaded = Loader::new().load(&data_kits().join("kind.yaml")).unwrap();
    let names: Vec<_> = loaded
        .kit
        .spec
        .services
        .selected
        .iter()
        .filter(|s| s.enabled)
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "cert-manager",
            "metrics-server",
            "node-feature-discovery",
            "ingress-nginx",
            "portainer"
        ]
    );
    assert_eq!(loaded.sources.len(), 2);
    assert!(loaded.sources[0].ends_with("layers/common.yaml"));
    assert_eq!(loaded.kit.metadata.name, "dev-kind");
}

#[test]
fn templated_kit_expands_nodes() {
    let loaded = Loader::new().load(&data_kits().join("rke2.yaml")).unwrap();
    let nodes = &loaded.kit.spec.nodes;
    assert_eq!(nodes.len(), 3);
    assert!(!nodes[0].has_role(Role::Worker));
    assert!(nodes[2].has_role(Role::Worker));
    assert!(matches!(loaded.kit.spec.cluster, Cluster::Rke2(_)));
}

#[test]
fn import_cycle_is_detected() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "a.yaml", &format!("{HEAD}imports: [b.yaml]\n"));
    write(d.path(), "b.yaml", &format!("{HEAD}imports: [a.yaml]\n"));
    let err = Loader::new().load(&d.path().join("a.yaml")).unwrap_err();
    assert!(
        matches!(err, ConfigError::ImportCycle { ref chain } if chain.len() == 3),
        "{err:?}"
    );
}

#[test]
fn schema_error_names_the_field() {
    let d = tempfile::tempdir().unwrap();
    let p = write(
        d.path(),
        "k.yaml",
        &format!(
            "{HEAD}metadata: {{name: x}}\nspec:\n  cluster: {{provider: kind, workers: many}}\n"
        ),
    );
    match Loader::new().load(&p).unwrap_err() {
        // Paths stop at internally tagged enums (`provider:`); the message
        // still names the offending value.
        ConfigError::Schema { field, message, .. } => {
            assert!(field.starts_with("spec.cluster"), "{field}");
            assert!(message.contains("many"), "{message}");
        }
        e => panic!("{e:?}"),
    }
}

#[test]
fn wrong_header_is_rejected() {
    let d = tempfile::tempdir().unwrap();
    let p = write(d.path(), "k.yaml", "apiVersion: v1\nkind: ConfigMap\n");
    assert!(matches!(
        Loader::new().load(&p).unwrap_err(),
        ConfigError::Header { .. }
    ));
}

#[test]
fn undefined_template_variable_is_an_error() {
    let d = tempfile::tempdir().unwrap();
    let p = write(
        d.path(),
        "k.yaml",
        &format!("{HEAD}metadata: {{name: '{{{{ nope }}}}'}}\n"),
    );
    assert!(matches!(
        Loader::new().load(&p).unwrap_err(),
        ConfigError::Template(_)
    ));
}

#[test]
fn yaml_error_has_location() {
    let d = tempfile::tempdir().unwrap();
    let p = write(d.path(), "k.yaml", &format!("{HEAD}metadata: [unclosed\n"));
    match Loader::new().load(&p).unwrap_err() {
        ConfigError::Yaml { span, .. } => assert!(span.is_some()),
        e => panic!("{e:?}"),
    }
}

#[test]
fn semantic_findings_are_collected() {
    let d = tempfile::tempdir().unwrap();
    let p = write(
        d.path(),
        "k.yaml",
        &format!(
            "{HEAD}metadata: {{name: Bad_Name}}
spec:
  registry: {{backend: external}}
  nodes:
    - {{name: n1, address: 10.0.0.1, roles: [worker]}}
    - {{name: n1, address: 10.0.0.1, roles: [], mac: nope}}
  cluster: {{provider: rke2, version: '1.34'}}
"
        ),
    );
    let kit = Loader::new().load(&p).unwrap().kit;
    let codes: Vec<_> = validate(&kit).into_iter().map(|f| f.code).collect();
    for expected in [
        "name",
        "registry.url",
        "node.duplicate-name",
        "node.duplicate-address",
        "node.roles",
        "node.mac",
        "cluster.version",
        "cluster.control-plane",
        "node.ssh",
    ] {
        assert!(codes.contains(&expected), "missing {expected} in {codes:?}");
    }
}

#[test]
fn harbor_admin_user_is_fixed() {
    let d = tempfile::tempdir().unwrap();
    let kit = |user: &str| {
        let p = write(
            d.path(),
            "k.yaml",
            &format!(
                "{HEAD}metadata: {{name: h}}\nspec:\n  registry: {{backend: harbor, username: {user}}}\n  \
                 cluster: {{provider: kind}}\n"
            ),
        );
        Loader::new().load(&p).unwrap().kit
    };
    let codes =
        |user: &str| -> Vec<_> { validate(&kit(user)).into_iter().map(|f| f.code).collect() };
    assert!(codes("bob").contains(&"registry.harbor-user"));
    assert!(!codes("admin").contains(&"registry.harbor-user"));
}

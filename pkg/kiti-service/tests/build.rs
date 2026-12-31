// SPDX-License-Identifier: Apache-2.0
//! `service build` of a local chart (no images, so no registry is contacted).

use kiti_config::Loader;

#[tokio::test]
async fn renders_for_the_kits_kubernetes_version() {
    let d = tempfile::tempdir().unwrap();
    let write = |f: &str, text: &str| {
        let p = d.path().join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    write(
        "chart/Chart.yaml",
        "apiVersion: v2\nname: c\nversion: 1.0.0\nkubeVersion: '>=1.35.0-0'\n",
    );
    write(
        "chart/templates/cm.yaml",
        "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: c}\n",
    );
    write(
        "catalog.yaml",
        "apiVersion: kiti.dev/v1alpha1\nkind: ServiceCatalog\nmetadata: {name: t}\nspec:\n  \
         services:\n    - {name: app, version: '1', namespace: a, chart: {path: chart}}\n",
    );
    write(
        "kit.yaml",
        "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: t}\nspec:\n  \
         cluster: {provider: existing, kubeconfig: {file: kc}, version: v1.35.12}\n  \
         registry: {backend: external, url: 'https://registry.example:443'}\n  \
         services:\n    catalogs: [catalog.yaml]\n    selected: [{name: app}]\n",
    );
    std::fs::create_dir_all(d.path().join(".kiti/secrets")).unwrap();
    let loaded = Loader::new().load(&d.path().join("kit.yaml")).unwrap();
    let built = kiti_service::build(
        &loaded,
        Some("v1.35.12+rke2r1"),
        kiti_nodes::UnknownHosts::Reject,
    )
    .await
    .unwrap();
    assert_eq!(built[0].objects, 1);
}

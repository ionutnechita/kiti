// SPDX-License-Identifier: Apache-2.0
//! Rendered manifests parse as Helm applies them.

use kiti_service::{RenderOptions, render_service, selected};

/// A block scalar ending a manifest keeps its final newline, as with Helm
/// (Rook rejects a `rook-config-override` without one).
#[test]
fn a_final_block_scalar_keeps_its_newline() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let chart = root.join("catalog/charts/app");
    std::fs::create_dir_all(chart.join("templates")).unwrap();
    std::fs::write(
        chart.join("Chart.yaml"),
        "apiVersion: v2\nname: app\nversion: 0.1.0\n",
    )
    .unwrap();
    std::fs::write(
        chart.join("templates/cm.yaml"),
        "{{- if .Values.config -}}\napiVersion: v1\nkind: ConfigMap\nmetadata: {name: app}\ndata:\n  config: |\n    {{- .Values.config | nindent 4 }}\n{{- end }}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("catalog/catalog.yaml"),
        "apiVersion: kiti.dev/v1alpha1\nkind: ServiceCatalog\nmetadata: {name: t}\nspec:\n  services:\n    - {name: app, version: '0.1.0', namespace: apps, chart: {path: charts/app}}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("kit.yaml"),
        "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: t}\nspec:\n  cluster: {provider: kind}\n  services:\n    catalogs: [catalog/catalog.yaml]\n    selected:\n      - name: app\n        values: {config: \"[global]\\na = 1\\n\"}\n",
    )
    .unwrap();
    let loaded = kiti_config::Loader::new()
        .load(&root.join("kit.yaml"))
        .unwrap();
    let svc = selected(&loaded).unwrap().remove(0);
    let values = svc.values.clone();
    let r = render_service(&svc, &chart, values, RenderOptions::default()).unwrap();
    assert_eq!(r.objects[0].data["data"]["config"], "[global]\na = 1\n");
}

/// The sample apps render offline: the `.j2` manifests with the kit's
/// context, the local chart with the kit's values; images pinned.
#[test]
fn sample_apps_render() {
    let kit = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/apps/kit.yaml");
    let loaded = kiti_config::Loader::new().load(&kit).unwrap();
    let services = selected(&loaded).unwrap();
    for (name, want) in [
        ("hello", "--name=sample-apps-hello"),
        ("hello-helm", "--name=hello from Helm"),
    ] {
        let svc = services.iter().find(|s| s.name() == name).unwrap();
        let src = svc
            .entry
            .manifests
            .as_ref()
            .or(svc.entry.chart.as_ref())
            .unwrap();
        let local = svc
            .base_dir
            .as_ref()
            .unwrap()
            .join(src.path.as_ref().unwrap());
        let ro = RenderOptions {
            context: kiti_service::executor_context(&loaded),
            ..RenderOptions::default()
        };
        let r = render_service(svc, &local, svc.values.clone(), ro).unwrap();
        let deploy = r
            .objects
            .iter()
            .find(|o| o.types.as_ref().unwrap().kind == "Deployment")
            .unwrap();
        let c = &deploy.data["spec"]["template"]["spec"]["containers"][0];
        assert_eq!(c["args"][1], want, "{name}");
        assert!(c["image"].as_str().unwrap().contains("@sha256:"), "{name}");
        assert!(
            r.objects
                .iter()
                .any(|o| o.types.as_ref().unwrap().kind == "Ingress")
        );
    }
}

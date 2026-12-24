// SPDX-License-Identifier: Apache-2.0
//! Values files and secret placeholders through selection and rendering;
//! a resolved secret never reaches the log.

use std::io::Write as _;
use std::sync::{Arc, Mutex};

use kiti_service::{BUILD_PLACEHOLDER, RenderOptions, render_service, selected};

#[derive(Clone, Default)]
struct Buf(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Buf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

const SECRET: &str = "s3cr3t-value-91x";

#[test]
fn secret_values_render_only_when_resolved_and_are_never_logged() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let chart = root.join("catalog/charts/app");
    std::fs::create_dir_all(chart.join("templates")).unwrap();
    std::fs::write(
        chart.join("Chart.yaml"),
        "apiVersion: v2\nname: app\nversion: 0.1.0\n",
    )
    .unwrap();
    std::fs::write(chart.join("values.yaml"), "replicas: 1\n").unwrap();
    std::fs::write(
        chart.join("templates/secret.yaml"),
        "apiVersion: v1\nkind: Secret\nmetadata: {name: app}\nstringData:\n  password: {{ .Values.password | quote }}\n  replicas: {{ .Values.replicas | quote }}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("catalog/catalog.yaml"),
        "apiVersion: kiti.dev/v1alpha1\nkind: ServiceCatalog\nmetadata: {name: t}\nspec:\n  services:\n    - {name: app, version: '0.1.0', namespace: apps, chart: {path: charts/app}}\n",
    )
    .unwrap();
    std::fs::write(root.join("app-values.yaml"), "replicas: 3\n").unwrap();
    std::fs::write(root.join("pw"), format!("{SECRET}\n")).unwrap();
    std::fs::write(
        root.join("kit.yaml"),
        "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: t}\nspec:\n  cluster: {provider: kind}\n  services:\n    catalogs: [catalog/catalog.yaml]\n    selected:\n      - name: app\n        valuesFiles: [app-values.yaml]\n        values: {password: {kitiSecret: {file: pw}}}\n",
    )
    .unwrap();
    let loaded = kiti_config::Loader::new()
        .load(&root.join("kit.yaml"))
        .unwrap();

    let buf = Buf::default();
    let sub = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer({
            let b = buf.clone();
            move || b.clone()
        })
        .finish();
    tracing::subscriber::with_default(sub, || {
        let svc = selected(&loaded).unwrap().remove(0);
        tracing::debug!(?svc, "resolved");
        assert_eq!(svc.values["replicas"], 3);

        let build = kiti_service::with_placeholders(&svc.values);
        let r = render_service(&svc, &chart, build, RenderOptions::default()).unwrap();
        let data = &r.objects[0].data["stringData"];
        assert_eq!(data["password"], BUILD_PLACEHOLDER);
        assert_eq!(data["replicas"], "3");

        let live = kiti_service::with_secrets("app", &svc.values, root).unwrap();
        let r = render_service(&svc, &chart, live, RenderOptions::default()).unwrap();
        assert_eq!(r.objects[0].data["stringData"]["password"], SECRET);
    });
    let mut log = buf.0.lock().unwrap().clone();
    log.flush().unwrap();
    let log = String::from_utf8(log).unwrap();
    assert!(
        log.contains("resolved"),
        "the subscriber saw the events: {log}"
    );
    assert!(!log.contains(SECRET), "secret leaked into the log:\n{log}");
}

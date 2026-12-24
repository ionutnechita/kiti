// SPDX-License-Identifier: Apache-2.0
//! Validation rules of `spec.services` (catalog-independent).

use kiti_config::{Loader, validate};

fn codes(selected: &str) -> Vec<&'static str> {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("k.yaml");
    std::fs::write(
        &p,
        format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: s}}\nspec:\n  \
             cluster: {{provider: kind}}\n  services: {{selected: {selected}}}\n"
        ),
    )
    .unwrap();
    let kit = Loader::new().load(&p).unwrap().kit;
    validate(&kit).into_iter().map(|f| f.code).collect()
}

#[test]
fn service_certificates() {
    assert!(
        codes(
            "[{name: web, tls: [{secretName: web-tls, dnsNames: [web.example.com, '*.apps.example.com'], \
             ipAddresses: [10.0.0.1], usages: [server auth, client auth], duration: 2160h}]}]"
        )
        .is_empty()
    );
    let c = codes(
        "[{name: web, tls: [{secretName: Web_TLS, dnsNames: ['bad name']}, \
         {secretName: Web_TLS}, {secretName: ok, ipAddresses: ['::1'], duration: 10m}]}]",
    );
    for code in [
        "service.tls-name",
        "service.tls-duplicate",
        "service.tls-dns",
        "service.tls-san",
        "service.tls-duration",
    ] {
        assert!(c.contains(&code), "{code}: {c:?}");
    }
}

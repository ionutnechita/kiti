// SPDX-License-Identifier: Apache-2.0
//! Validation of Day-0 options: PKI algorithm and Harbor's Trivy.

use kiti_config::{Loader, validate};

fn codes(spec: &str) -> Vec<&'static str> {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("k.yaml");
    std::fs::write(
        &p,
        format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: r}}\nspec:\n  \
             cluster: {{provider: kind}}\n{spec}"
        ),
    )
    .unwrap();
    let kit = Loader::new().load(&p).unwrap().kit;
    validate(&kit).into_iter().map(|f| f.code).collect()
}

#[test]
fn pki_algorithm() {
    let c = codes("  host:\n    pki: {algorithm: ecdsa-p256}\n");
    assert!(!c.contains(&"pki.algorithm"), "{c:?}");
    let c = codes(
        "  host:\n    pki: {algorithm: ecdsa-p384, ca: {cert: ca.crt, key: {file: ca.key}}}\n",
    );
    assert!(c.contains(&"pki.algorithm"), "{c:?}");
}

#[test]
fn pki_algorithm_is_typed() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("k.yaml");
    std::fs::write(
        &p,
        "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: r}\nspec:\n  \
         cluster: {provider: kind}\n  host:\n    pki: {algorithm: rsa}\n",
    )
    .unwrap();
    assert!(Loader::new().load(&p).is_err());
}

#[test]
fn trivy_needs_harbor() {
    let c = codes("  registry: {backend: harbor, trivy: true}\n");
    assert!(!c.contains(&"registry.trivy"), "{c:?}");
    let c = codes("  registry: {trivy: true}\n");
    assert!(c.contains(&"registry.trivy"), "{c:?}");
}

#[test]
fn trivy_db_pinned_by_digest() {
    let d = "sha256:".to_owned() + &"a".repeat(64);
    let c = codes(&format!(
        "  registry: {{backend: harbor, trivy: true, trivyDb: 'ghcr.io/aquasecurity/trivy-db:2@{d}'}}\n"
    ));
    assert!(!c.contains(&"registry.trivy-db"), "{c:?}");
    let c = codes(
        "  registry: {backend: harbor, trivy: true, trivyJavaDb: 'ghcr.io/aquasecurity/trivy-java-db:1'}\n",
    );
    assert!(c.contains(&"registry.trivy-db"), "{c:?}");
}

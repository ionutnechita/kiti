// SPDX-License-Identifier: Apache-2.0
//! Validation of `provider: existing` kits and of secrets in service values.

use kiti_api::v1alpha1::{Cluster, Kit};
use kiti_config::{Severity, validate};

fn kit(cluster: &str, services: &str) -> Kit {
    let yaml = format!(
        "apiVersion: kiti.dev/v1alpha1
kind: Kit
metadata: {{name: k}}
spec:
  cluster:
{cluster}
  services:
    selected:
{services}"
    );
    serde_norway::from_str(&yaml).unwrap_or_else(|e| panic!("{e}\n{yaml}"))
}

fn codes(k: &Kit, sev: Severity) -> Vec<&'static str> {
    validate(k)
        .into_iter()
        .filter(|f| f.severity == sev)
        .map(|f| f.code)
        .collect()
}

const EXISTING: &str = "    provider: existing
    kubeconfig: {file: edge.kubeconfig}
    context: edge-admin
    version: v1.34.1";

#[test]
fn existing_cluster_needs_no_nodes() {
    let k = kit(EXISTING, "      - name: metrics-server");
    let Cluster::Existing(e) = &k.spec.cluster else {
        panic!("not existing");
    };
    assert_eq!(e.context.as_deref(), Some("edge-admin"));
    assert!(!k.spec.cluster.uses_nodes());
    assert_eq!(codes(&k, Severity::Error), Vec::<&str>::new());

    let inline = kit(
        "    provider: existing\n    kubeconfig: {value: 'apiVersion: v1'}",
        "      - name: metrics-server",
    );
    assert_eq!(codes(&inline, Severity::Warning), ["secret.inline"]);

    let bad: Result<Kit, _> = serde_norway::from_str(
        "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {name: k}\nspec:\n  cluster: {provider: existing}\n",
    );
    assert!(bad.is_err(), "kubeconfig is required");
}

#[test]
fn secrets_in_service_values() {
    let k = kit(
        EXISTING,
        "      - name: grafana
        valuesFiles: [grafana.yaml]
        values:
          adminPassword: {kitiSecret: {env: GRAFANA_PASSWORD}}
          list: [{kitiSecret: {file: token}}]",
    );
    assert_eq!(codes(&k, Severity::Error), Vec::<&str>::new());
    assert_eq!(codes(&k, Severity::Warning), Vec::<&str>::new());

    let k = kit(
        EXISTING,
        "      - name: grafana
        values:
          a: {kitiSecret: {vault: x}}
          b: {kitiSecret: {env: X}, extra: 1}
          c: {kitiSecret: {value: inline}}",
    );
    assert_eq!(
        codes(&k, Severity::Error),
        ["service.values-secret", "service.values-secret"]
    );
    assert_eq!(codes(&k, Severity::Warning), ["secret.inline"]);
}

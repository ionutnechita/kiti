// SPDX-License-Identifier: Apache-2.0
//! Service TLS: the `kiti-ca` `ClusterIssuer` and per-service
//! `Certificate`s.
//!
//! When cert-manager is deployed, kiti issues an intermediate CA from the
//! workspace CA (bundle [`ISSUER_BUNDLE`] in the workspace PKI) and gives
//! it to cert-manager as the `ClusterIssuer` [`KITI_CA_ISSUER`]. The
//! workspace CA key never leaves the Day-0 host; certificates the cluster
//! issues still verify against the workspace CA (`ca.crt`).

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use kiti_api::v1alpha1::{CertificateUsage, KITI_CA_ISSUER, ServiceCertificate};
use kiti_core::Workspace;
use kiti_extensions::{CERT_MANAGER, ObjectSet};
use kiti_kube::{ApplyOptions, DynamicObject, KubeClient, ObjectRef, WaitOptions};
use kiti_pki::{CaOptions, Pki};
use serde_json::{Value, json};

use crate::deploy::DeployOptions;
use crate::{ResolvedService, ServiceError};

/// Workspace PKI bundle of the cluster's intermediate CA.
pub const ISSUER_BUNDLE: &str = "cluster-issuer";
/// Object set (`ext-kiti-ca`) holding the issuer's Secret and the
/// `ClusterIssuer`; pruned when cert-manager goes away.
pub const ISSUER_SET: &str = "kiti-ca";
/// Lifetime of the intermediate CA; reissued by `kiti service deploy` in
/// its last 30 days.
const ISSUER_VALIDITY: Duration = Duration::from_hours(2 * 365 * 24);
/// How long to retry applying certificates while cert-manager's webhook
/// starts.
const APPLY_RETRY: Duration = Duration::from_mins(3);

/// The issuer's Secret (in cert-manager's `namespace`, where a
/// `ClusterIssuer` reads it) and the `ClusterIssuer`. `chain_pem` is the
/// intermediate followed by the workspace CA, `ca_pem` the workspace CA.
pub fn issuer_objects(namespace: &str, chain_pem: &str, key_pem: &str, ca_pem: &str) -> Vec<Value> {
    let b64 = |s: &str| STANDARD.encode(s.as_bytes());
    vec![
        json!({
            "apiVersion": "v1",
            "kind": "Secret",
            "metadata": {"name": KITI_CA_ISSUER, "namespace": namespace},
            "type": "kubernetes.io/tls",
            "data": {
                "tls.crt": b64(chain_pem),
                "tls.key": b64(key_pem),
                "ca.crt": b64(ca_pem),
            },
        }),
        json!({
            "apiVersion": "cert-manager.io/v1",
            "kind": "ClusterIssuer",
            "metadata": {"name": KITI_CA_ISSUER},
            "spec": {"ca": {"secretName": KITI_CA_ISSUER}},
        }),
    ]
}

/// One `Certificate` per entry, named after its Secret, in `namespace`.
pub fn certificate_objects(namespace: &str, certs: &[ServiceCertificate]) -> Vec<Value> {
    certs
        .iter()
        .map(|c| {
            let usages: Vec<&str> = if c.usages.is_empty() {
                vec![
                    CertificateUsage::DigitalSignature.as_str(),
                    CertificateUsage::ServerAuth.as_str(),
                ]
            } else {
                c.usages.iter().map(|u| u.as_str()).collect()
            };
            let mut spec = json!({
                "secretName": c.secret_name,
                "usages": usages,
                "privateKey": {"algorithm": "ECDSA", "size": 256, "rotationPolicy": "Always"},
                "issuerRef": {
                    "group": "cert-manager.io",
                    "kind": "ClusterIssuer",
                    "name": c.issuer.as_deref().unwrap_or(KITI_CA_ISSUER),
                },
            });
            if let Some(cn) = c.dns_names.first() {
                spec["commonName"] = json!(cn);
            }
            if !c.dns_names.is_empty() {
                spec["dnsNames"] = json!(c.dns_names);
            }
            if !c.ip_addresses.is_empty() {
                spec["ipAddresses"] = json!(c.ip_addresses);
            }
            if let Some(d) = c.duration {
                spec["duration"] = json!(format!("{}s", d.as_secs()));
            }
            json!({
                "apiVersion": "cert-manager.io/v1",
                "kind": "Certificate",
                "metadata": {"name": c.secret_name, "namespace": namespace},
                "spec": spec,
            })
        })
        .collect()
}

/// The issuer's object set when cert-manager is among `services`, from
/// the intermediate CA (issued or reused) of the workspace at `base_dir`.
/// `None` without cert-manager; an error when the workspace has no CA.
pub(crate) fn issuer_set(
    base_dir: &std::path::Path,
    services: &[ResolvedService],
) -> Result<Option<ObjectSet>, ServiceError> {
    let Some(cm) = services.iter().find(|s| s.name() == CERT_MANAGER) else {
        return Ok(None);
    };
    let pki = Pki::for_workspace(&Workspace::new(base_dir));
    let ca = pki.load_ca()?.ok_or(ServiceError::NoCa)?;
    let opts = CaOptions {
        common_name: "kiti cluster issuer".into(),
        validity: ISSUER_VALIDITY,
        ..CaOptions::default()
    };
    let int = pki.ensure_intermediate(&ca, ISSUER_BUNDLE, &opts)?;
    let chain = format!("{}{}", int.cert_pem(), ca.cert_pem());
    Ok(Some(ObjectSet {
        name: ISSUER_SET,
        after: vec![CERT_MANAGER],
        objects: issuer_objects(&cm.namespace, &chain, int.key_pem(), ca.cert_pem()),
    }))
}

/// Apply the service's `Certificate`s and wait until cert-manager has
/// issued them, so the Secrets exist before the service starts. Returns
/// the objects, to be kept in the service's own apply set (removed with
/// it). Nothing happens in a dry run (the CRD may not exist yet).
pub(crate) async fn issue_certificates(
    client: &KubeClient,
    svc: &ResolvedService,
    opts: &DeployOptions,
) -> Result<Vec<DynamicObject>, ServiceError> {
    if svc.tls.is_empty() || opts.dry_run {
        return Ok(Vec::new());
    }
    crate::pipeline::ensure_namespace(client, &svc.namespace).await?;
    // Labelled as members of the service's set already, so that applying
    // the set afterwards changes nothing.
    let inventory = crate::inventory_for(svc.name())?;
    let objects: Vec<DynamicObject> = certificate_objects(&svc.namespace, &svc.tls)
        .into_iter()
        .map(|o| {
            let mut o: DynamicObject =
                serde_json::from_value(o).expect("rendered objects are objects");
            kiti_kube::set_labels(&mut o, Some(inventory.name()));
            o
        })
        .collect();
    let apply = ApplyOptions {
        default_namespace: Some(svc.namespace.clone()),
        ..ApplyOptions::default()
    };
    let deadline = tokio::time::Instant::now() + APPLY_RETRY;
    let applied = loop {
        match client.apply(objects.clone(), &apply).await {
            Ok(a) => break a,
            Err(e) if tokio::time::Instant::now() < deadline => {
                tracing::info!(service = %svc.name(), error = %e, "certificates not accepted yet; retrying");
                let tick = tokio::time::sleep(Duration::from_secs(5));
                match &opts.cancel {
                    Some(c) => tokio::select! {
                        () = tick => {}
                        () = c.cancelled() => return Err(ServiceError::Cancelled),
                    },
                    None => tick.await,
                }
            }
            Err(e) => return Err(e.into()),
        }
    };
    let refs: Vec<ObjectRef> = applied.into_iter().map(|r| r.object).collect();
    let mut wait = WaitOptions::with_timeout(svc.timeout);
    if let Some(c) = &opts.cancel {
        wait = wait.cancel_on(c.clone());
    }
    client.wait_ready(&refs, &wait).await?;
    tracing::info!(service = %svc.name(), certificates = refs.len(), "certificates issued");
    Ok(objects)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issuer_secret_and_cluster_issuer() {
        let o = issuer_objects("cm", "INT\nROOT\n", "KEY", "ROOT\n");
        assert_eq!(o[0]["kind"], "Secret");
        assert_eq!(o[0]["metadata"]["namespace"], "cm");
        assert_eq!(o[0]["type"], "kubernetes.io/tls");
        let decoded = |k: &str| {
            String::from_utf8(STANDARD.decode(o[0]["data"][k].as_str().unwrap()).unwrap()).unwrap()
        };
        assert_eq!(decoded("tls.crt"), "INT\nROOT\n");
        assert_eq!(decoded("tls.key"), "KEY");
        assert_eq!(decoded("ca.crt"), "ROOT\n");
        assert_eq!(
            o[1],
            json!({
                "apiVersion": "cert-manager.io/v1",
                "kind": "ClusterIssuer",
                "metadata": {"name": "kiti-ca"},
                "spec": {"ca": {"secretName": "kiti-ca"}},
            })
        );
    }

    #[test]
    fn certificates_per_entry() {
        let certs: Vec<ServiceCertificate> = serde_json::from_value(json!([
            {"secretName": "web-tls", "dnsNames": ["web.example.com", "web"],
             "ipAddresses": ["10.0.0.1"], "duration": "720h"},
            {"secretName": "client", "ipAddresses": ["::1"],
             "usages": ["digital signature", "client auth"], "issuer": "other"},
        ]))
        .unwrap();
        let o = certificate_objects("apps", &certs);
        assert_eq!(
            o[0],
            json!({
                "apiVersion": "cert-manager.io/v1",
                "kind": "Certificate",
                "metadata": {"name": "web-tls", "namespace": "apps"},
                "spec": {
                    "secretName": "web-tls",
                    "commonName": "web.example.com",
                    "dnsNames": ["web.example.com", "web"],
                    "ipAddresses": ["10.0.0.1"],
                    "duration": "2592000s",
                    "usages": ["digital signature", "server auth"],
                    "privateKey": {"algorithm": "ECDSA", "size": 256, "rotationPolicy": "Always"},
                    "issuerRef": {"group": "cert-manager.io", "kind": "ClusterIssuer", "name": "kiti-ca"},
                },
            })
        );
        assert!(o[1]["spec"].get("commonName").is_none());
        assert_eq!(
            o[1]["spec"]["usages"],
            json!(["digital signature", "client auth"])
        );
        assert_eq!(o[1]["spec"]["issuerRef"]["name"], "other");
    }

    #[test]
    fn issuer_set_uses_an_intermediate() {
        let dir = tempfile::tempdir().unwrap();
        let svc = |name: &str| ResolvedService {
            entry: serde_json::from_value(json!({
                "name": name, "version": "1", "namespace": "cm", "chart": {"path": "x"},
            }))
            .unwrap(),
            base_dir: None,
            namespace: "cm".into(),
            values: json!({}),
            timeout: Duration::from_secs(1),
            tls: Vec::new(),
        };
        assert!(issuer_set(dir.path(), &[svc("app")]).unwrap().is_none());
        assert!(matches!(
            issuer_set(dir.path(), &[svc(CERT_MANAGER)]),
            Err(ServiceError::NoCa)
        ));
        let pki = Pki::for_workspace(&Workspace::new(dir.path()));
        let ca = pki.ensure_ca(&CaOptions::default()).unwrap();
        let set = issuer_set(dir.path(), &[svc(CERT_MANAGER)])
            .unwrap()
            .unwrap();
        assert_eq!(set.after, [CERT_MANAGER]);
        let data = &set.objects[0]["data"];
        let chain =
            String::from_utf8(STANDARD.decode(data["tls.crt"].as_str().unwrap()).unwrap()).unwrap();
        assert!(chain.ends_with(ca.cert_pem()));
        assert!(!chain.starts_with(ca.cert_pem()));
        let key =
            String::from_utf8(STANDARD.decode(data["tls.key"].as_str().unwrap()).unwrap()).unwrap();
        assert_ne!(key, ca.key_pem(), "the workspace CA key stays on the host");
        let again = issuer_set(dir.path(), &[svc(CERT_MANAGER)])
            .unwrap()
            .unwrap();
        assert_eq!(again.objects, set.objects, "the intermediate is reused");
    }
}

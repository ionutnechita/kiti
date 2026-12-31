// SPDX-License-Identifier: Apache-2.0
//! Service TLS: the `kiti-ca` `ClusterIssuer` and per-service
//! `Certificate`s.
//!
//! When cert-manager is deployed, kiti issues an intermediate CA from the
//! workspace CA (bundle [`ISSUER_BUNDLE`] in the workspace PKI), or takes
//! the one the kit provides (`spec.host.pki.issuer`), and gives it to
//! cert-manager as the `ClusterIssuer` [`KITI_CA_ISSUER`]. The workspace
//! CA key never leaves the Day-0 host; certificates the cluster issues
//! still verify against the workspace CA (`ca.crt`).
//!
//! When the intermediate changes (`kiti pki rotate`), the next deploy asks
//! cert-manager to reissue every certificate still signed by the old one.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use kiti_api::v1alpha1::{CertificateUsage, KITI_CA_ISSUER, ServiceCertificate};
use kiti_config::{Finding, LoadedKit, Severity};
use kiti_core::Workspace;
use kiti_extensions::{CERT_MANAGER, ObjectSet};
use kiti_kube::{ApplyOptions, DynamicObject, KubeClient, ObjectRef, WaitOptions};
use kiti_pki::{CaOptions, CertInfo, Pki};
use secrecy::ExposeSecret;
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
/// intermediate followed by the certificates up to its root, `ca_pem`
/// that root (the workspace CA unless the kit's CA file names its root).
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

/// The issuer's object set when cert-manager is among `services`, and the
/// intermediate's certificate: the kit's (`spec.host.pki.issuer`) or one
/// issued (or reused) from the workspace CA. `None` without cert-manager;
/// an error when the workspace has no CA.
pub(crate) fn issuer_set(
    loaded: &LoadedKit,
    services: &[ResolvedService],
) -> Result<Option<(ObjectSet, String)>, ServiceError> {
    let Some(cm) = services.iter().find(|s| s.name() == CERT_MANAGER) else {
        return Ok(None);
    };
    let pki = Pki::for_workspace(&Workspace::new(&loaded.base_dir));
    let ca = pki.load_ca()?.ok_or(ServiceError::NoCa)?;
    let int = if let Some(pair) = &loaded.kit.spec.host.pki.issuer {
        let (cert, key) = kiti_day0::read_pair(loaded, pair)?;
        pki.import_intermediate(&ca, ISSUER_BUNDLE, &cert, key.expose_secret())?
    } else {
        let opts = CaOptions {
            common_name: "kiti cluster issuer".into(),
            validity: ISSUER_VALIDITY,
            ..CaOptions::default()
        };
        pki.ensure_intermediate(&ca, ISSUER_BUNDLE, &opts)?
    };
    let chain = ca.chain_for(int.cert_pem())?;
    // cert-manager joins `ca.crt` to the chain and wants one chain: the
    // last certificate, the root of the chain, not the whole CA file.
    let root = chain
        .rfind("-----BEGIN CERTIFICATE-----")
        .map_or(chain.as_str(), |i| &chain[i..]);
    let set = ObjectSet {
        name: ISSUER_SET,
        after: vec![CERT_MANAGER],
        objects: issuer_objects(&cm.namespace, &chain, int.key_pem(), root),
    };
    Ok(Some((set, int.cert_pem().to_owned())))
}

/// The issuer's object set as far as a dry run knows it: the names, without
/// the intermediate, which issuing would write to the workspace.
pub(crate) fn issuer_preview(services: &[ResolvedService]) -> Option<ObjectSet> {
    let cm = services.iter().find(|s| s.name() == CERT_MANAGER)?;
    Some(ObjectSet {
        name: ISSUER_SET,
        after: vec![CERT_MANAGER],
        objects: issuer_objects(&cm.namespace, "", "", ""),
    })
}

/// `kiti kit validate`: whether cert-manager's `kiti-ca` issuer can work
/// with the kit's CA files (`spec.host.pki`), or the workspace CA.
/// Reads certificates only, never keys.
pub fn check_pki(loaded: &LoadedKit) -> Vec<Finding> {
    let kit = &loaded.kit;
    let cert_manager = kit
        .spec
        .services
        .selected
        .iter()
        .any(|s| s.enabled && s.name == CERT_MANAGER);
    if !cert_manager {
        return Vec::new();
    }
    let finding = |severity, message: String| {
        vec![Finding {
            severity,
            code: "pki.issuer",
            path: "spec.host.pki.issuer".into(),
            message,
        }]
    };
    let pki = &kit.spec.host.pki;
    let from_kit = pki.ca.is_some();
    let ca_path = pki.ca.as_ref().map_or_else(
        || {
            Pki::for_workspace(&Workspace::new(&loaded.base_dir))
                .ca_dir()
                .join(kiti_pki::CA_CERT)
        },
        |pair| loaded.base_dir.join(&pair.cert),
    );
    // Missing files: the loader and `kiti init` report them.
    let Ok(ca_pem) = std::fs::read_to_string(&ca_path) else {
        return Vec::new();
    };
    if let Some(pair) = &pki.issuer {
        let path = loaded.base_dir.join(&pair.cert);
        return match std::fs::read_to_string(&path) {
            Err(e) => finding(
                Severity::Error,
                format!("cannot read `{}`: {e}", path.display()),
            ),
            Ok(pem) => match kiti_pki::chain_to_ca(&ca_pem, &pem) {
                Ok(_) => Vec::new(),
                Err(reason) => finding(Severity::Error, reason),
            },
        };
    }
    let path_len = CertInfo::from_pem(&ca_pem).ok().and_then(|i| i.path_len);
    if path_len != Some(0) {
        return Vec::new();
    }
    let message = if from_kit {
        "the CA allows no intermediates (path length 0), so cert-manager's `kiti-ca` issuer \
         cannot be issued from it: give an intermediate your organisation issued here"
    } else {
        "the workspace CA allows no intermediates (path length 0, created by an older kiti): \
         replace it with `kiti pki rotate --ca`, or give an intermediate here"
    };
    finding(Severity::Warning, message.into())
}

/// Apply the service's `Certificate`s and wait until cert-manager has
/// issued them, so the Secrets exist before the service starts. Returns
/// the objects, to be kept in the service's own apply set (removed with
/// it). A dry run only returns them: they are members of the set.
///
/// `issuer_pem` is the `kiti-ca` intermediate: certificates of that issuer
/// whose Secret another intermediate signed (before a rotation) are
/// reissued, and waited for.
pub(crate) async fn issue_certificates(
    client: &KubeClient,
    svc: &ResolvedService,
    opts: &DeployOptions,
    issuer_pem: Option<&str>,
) -> Result<Vec<DynamicObject>, ServiceError> {
    if svc.tls.is_empty() {
        return Ok(Vec::new());
    }
    if !opts.dry_run {
        crate::pipeline::ensure_namespace(client, &svc.namespace).await?;
    }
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
    if opts.dry_run {
        return Ok(objects);
    }
    let planned = objects
        .iter()
        .map(ObjectRef::from_object)
        .collect::<Result<Vec<_>, _>>()?;
    client.record_planned(&inventory, &planned).await?;
    let apply = ApplyOptions {
        default_namespace: Some(svc.namespace.clone()),
        strict: true,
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
    if let Some(issuer_pem) = issuer_pem {
        renew_stale(client, svc, issuer_pem, opts).await?;
    }
    tracing::info!(service = %svc.name(), certificates = refs.len(), "certificates issued");
    Ok(objects)
}

/// Reissue the service's `kiti-ca` certificates whose Secret was not
/// signed by `issuer_pem` (the way `cmctl renew` does: an `Issuing`
/// condition), then wait until every Secret holds one that was.
async fn renew_stale(
    client: &KubeClient,
    svc: &ResolvedService,
    issuer_pem: &str,
    opts: &DeployOptions,
) -> Result<(), ServiceError> {
    let ns = &svc.namespace;
    let mut stale = Vec::new();
    for c in svc.tls.iter().filter(|c| c.issuer.is_none()) {
        let pem = client.secret_data(ns, &c.secret_name, "tls.crt").await?;
        let pem = String::from_utf8_lossy(pem.expose_secret()).into_owned();
        if kiti_pki::is_signed_by(&pem, issuer_pem) {
            continue;
        }
        let r = ObjectRef::new(
            "cert-manager.io/v1",
            "Certificate",
            Some(ns),
            &c.secret_name,
        );
        let current = client.get(&r).await?;
        let conditions = renewal_conditions(current.as_ref().map(|o| &o.data));
        tracing::info!(service = %svc.name(), certificate = %c.secret_name, "issuer changed; reissuing");
        client
            .patch_status(&r, json!({ "conditions": conditions }))
            .await?;
        stale.push(c.secret_name.clone());
    }
    let deadline = tokio::time::Instant::now() + svc.timeout;
    while !stale.is_empty() {
        let mut still = Vec::new();
        for name in stale {
            let pem = client.secret_data(ns, &name, "tls.crt").await?;
            let pem = String::from_utf8_lossy(pem.expose_secret()).into_owned();
            if !kiti_pki::is_signed_by(&pem, issuer_pem) {
                still.push(name);
            }
        }
        stale = still;
        if stale.is_empty() {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(kiti_kube::KubeError::WaitTimeout {
                what: format!("reissued certificates {} in {ns}", stale.join(", ")),
                timeout: svc.timeout,
                pending: Vec::new(),
            }
            .into());
        }
        let tick = tokio::time::sleep(Duration::from_secs(2));
        match &opts.cancel {
            Some(c) => tokio::select! {
                () = tick => {}
                () = c.cancelled() => return Err(ServiceError::Cancelled),
            },
            None => tick.await,
        }
    }
    Ok(())
}

/// The Certificate's conditions with `Issuing` set, to trigger reissuance.
fn renewal_conditions(object: Option<&Value>) -> Vec<Value> {
    let mut conditions: Vec<Value> = object
        .and_then(|o| o["status"]["conditions"].as_array())
        .map(|c| {
            c.iter()
                .filter(|c| c["type"] != "Issuing")
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    conditions.push(json!({
        "type": "Issuing",
        "status": "True",
        "reason": "ManuallyTriggered",
        "message": "kiti: the kiti-ca issuer changed",
    }));
    conditions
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

    fn svc(name: &str) -> ResolvedService {
        ResolvedService {
            entry: serde_json::from_value(json!({
                "name": name, "version": "1", "namespace": "cm", "chart": {"path": "x"},
            }))
            .unwrap(),
            base_dir: None,
            namespace: "cm".into(),
            values: json!({}),
            timeout: Duration::from_secs(1),
            tls: Vec::new(),
        }
    }

    fn kit(dir: &std::path::Path, extra: &str) -> LoadedKit {
        let p = dir.join("kit.yaml");
        std::fs::write(
            &p,
            format!(
                "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: t}}\nspec:\n  \
                 cluster: {{provider: kind}}\n  services: {{selected: [{{name: cert-manager}}]}}\n{extra}"
            ),
        )
        .unwrap();
        kiti_config::Loader::new().load(&p).unwrap()
    }

    fn decoded(set: &ObjectSet, key: &str) -> String {
        let data = &set.objects[0]["data"];
        String::from_utf8(STANDARD.decode(data[key].as_str().unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn issuer_set_uses_an_intermediate() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = kit(dir.path(), "");
        assert!(issuer_set(&loaded, &[svc("app")]).unwrap().is_none());
        assert!(matches!(
            issuer_set(&loaded, &[svc(CERT_MANAGER)]),
            Err(ServiceError::NoCa)
        ));
        let pki = Pki::for_workspace(&Workspace::new(dir.path()));
        let ca = pki.ensure_ca(&CaOptions::default()).unwrap();
        let (set, int) = issuer_set(&loaded, &[svc(CERT_MANAGER)]).unwrap().unwrap();
        assert_eq!(set.after, [CERT_MANAGER]);
        let chain = decoded(&set, "tls.crt");
        assert_eq!(chain, format!("{int}{}", ca.cert_pem()));
        assert!(kiti_pki::is_signed_by(&int, ca.cert_pem()));
        assert_ne!(
            decoded(&set, "tls.key"),
            ca.key_pem(),
            "the workspace CA key stays on the host"
        );
        let (again, _) = issuer_set(&loaded, &[svc(CERT_MANAGER)]).unwrap().unwrap();
        assert_eq!(again.objects, set.objects, "the intermediate is reused");

        // After a CA rotation the next deploy gets one from the new CA.
        let new = pki.rotate_ca(&CaOptions::default()).unwrap();
        let (rotated, int2) = issuer_set(&loaded, &[svc(CERT_MANAGER)]).unwrap().unwrap();
        assert_ne!(rotated.objects, set.objects);
        assert!(kiti_pki::is_signed_by(&int2, new.cert_pem()));
        assert!(pki.pending().unwrap().is_empty());
    }

    /// `(cert, key)` PEM of a CA signed by `parent` (self-signed without).
    fn make_ca(cn: &str, path_len: u8, parent: Option<&(String, String)>) -> (String, String) {
        let key = rcgen::KeyPair::generate().unwrap();
        let mut p = rcgen::CertificateParams::default();
        p.distinguished_name.push(rcgen::DnType::CommonName, cn);
        p.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Constrained(path_len));
        p.key_usages = vec![
            rcgen::KeyUsagePurpose::KeyCertSign,
            rcgen::KeyUsagePurpose::CrlSign,
        ];
        let cert = match parent {
            None => p.self_signed(&key).unwrap(),
            Some((c, k)) => {
                let k = rcgen::KeyPair::from_pem(k).unwrap();
                p.signed_by(&key, &rcgen::Issuer::from_ca_cert_pem(c, k).unwrap())
                    .unwrap()
            }
        };
        (cert.pem(), key.serialize_pem())
    }

    #[test]
    fn kit_issuer_with_a_path_len_0_ca() {
        let dir = tempfile::tempdir().unwrap();
        let root = make_ca("Corp Root", 1, None);
        let site = make_ca("Site CA", 0, Some(&root));
        let int = make_ca("Cluster issuer", 0, Some(&root));
        let write = |name: &str, s: &str| std::fs::write(dir.path().join(name), s).unwrap();
        write("ca.pem", &format!("{}{}", site.0, root.0));
        write("ca.key", &site.1);
        write("int.pem", &int.0);
        write("int.key", &int.1);
        let ca_only = "  host: {pki: {ca: {cert: ca.pem, key: {file: ca.key}}}}\n";
        let loaded = kit(dir.path(), ca_only);
        let codes = |l: &LoadedKit| -> Vec<(Severity, &str)> {
            check_pki(l)
                .into_iter()
                .map(|f| (f.severity, f.code))
                .collect()
        };
        assert_eq!(codes(&loaded), [(Severity::Warning, "pki.issuer")]);
        let pki = Pki::for_workspace(&Workspace::new(dir.path()));
        pki.import_ca(&format!("{}{}", site.0, root.0), &site.1)
            .unwrap();
        assert!(matches!(
            issuer_set(&loaded, &[svc(CERT_MANAGER)]),
            Err(ServiceError::Pki(kiti_pki::PkiError::CaPathLen { .. }))
        ));

        let with_issuer = "  host: {pki: {ca: {cert: ca.pem, key: {file: ca.key}}, \
                           issuer: {cert: int.pem, key: {file: int.key}}}}\n";
        let loaded = kit(dir.path(), with_issuer);
        assert!(codes(&loaded).is_empty(), "{:?}", check_pki(&loaded));
        let (set, cert) = issuer_set(&loaded, &[svc(CERT_MANAGER)]).unwrap().unwrap();
        assert_eq!(cert, int.0);
        assert_eq!(decoded(&set, "tls.crt"), format!("{}{}", int.0, root.0));
        assert_eq!(decoded(&set, "ca.crt"), root.0, "the chain's root only");
        assert_eq!(decoded(&set, "tls.key").trim(), int.1.trim());

        // An intermediate the path-length-0 CA issued is refused.
        let bad = make_ca("Under site", 0, Some(&site));
        write("int.pem", &bad.0);
        write("int.key", &bad.1);
        assert_eq!(codes(&loaded), [(Severity::Error, "pki.issuer")]);
        assert!(matches!(
            issuer_set(&loaded, &[svc(CERT_MANAGER)]),
            Err(ServiceError::Pki(kiti_pki::PkiError::IssuerImport { .. }))
        ));
    }

    #[test]
    fn renewal_sets_issuing() {
        let c = renewal_conditions(Some(&json!({"status": {"conditions": [
            {"type": "Ready", "status": "True"},
            {"type": "Issuing", "status": "False"},
        ]}})));
        assert_eq!(c.len(), 2);
        assert_eq!(c[0]["type"], "Ready");
        assert_eq!(c[1]["type"], "Issuing");
        assert_eq!(c[1]["status"], "True");
        assert_eq!(renewal_conditions(None).len(), 1);
    }
}

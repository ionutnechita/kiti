// SPDX-License-Identifier: Apache-2.0
//! Extensions in the pipeline: the services they imply join the kit's
//! selection; their objects are applied as apply sets `ext-<name>` once
//! the services they need are ready.

use std::time::Duration;

use kiti_api::v1alpha1::{Extensions, ServiceSelection};
use kiti_extensions::ObjectSet;
use kiti_kube::{DeleteOptions, DynamicObject, Inventory, KubeClient};

use crate::ServiceError;
use crate::deploy::{
    DeployOptions, DeployReport, Removal, SetOf, apply_inventory, remove_inventory,
};

/// How long to retry applying an extension's objects: right after an
/// operator is ready its admission webhooks may still be starting.
const APPLY_RETRY: Duration = Duration::from_mins(3);

/// The kit's selection plus the services its extensions need (appended,
/// unless the kit selects them itself, e.g. with values) and cert-manager
/// when a service has certificates. Values the extensions need are merged
/// under the selection's `values`.
pub(crate) fn selection(
    selected: &[ServiceSelection],
    ext: &Extensions,
) -> Result<Vec<ServiceSelection>, ServiceError> {
    let mut out = selected.to_vec();
    let tls = selected.iter().find(|s| s.enabled && !s.tls.is_empty());
    let mut needed: Vec<&str> = kiti_extensions::services(ext);
    if tls.is_some() && !needed.contains(&kiti_extensions::CERT_MANAGER) {
        needed.push(kiti_extensions::CERT_MANAGER);
    }
    for name in needed {
        match selected.iter().find(|s| s.name == name) {
            Some(s) if !s.enabled => {
                return Err(match tls {
                    Some(t) if !kiti_extensions::services(ext).contains(&name) => {
                        ServiceError::TlsNeedsCertManager {
                            service: t.name.clone(),
                        }
                    }
                    _ => ServiceError::ExtensionNeedsService {
                        service: name.to_owned(),
                    },
                });
            }
            Some(_) => {}
            None => out.push(ServiceSelection {
                name: name.to_owned(),
                enabled: true,
                version: None,
                namespace: None,
                values_files: Vec::new(),
                values: None,
                timeout: None,
                tls: Vec::new(),
            }),
        }
    }
    for (name, values) in kiti_extensions::service_values(ext) {
        if let Some(s) = out.iter_mut().find(|s| s.name == name) {
            let mut merged = values;
            if let Some(v) = &s.values {
                crate::resolve::merge_values(&mut merged, v);
            }
            s.values = Some(merged);
        }
    }
    Ok(out)
}

fn inventory(set: &str) -> Result<Inventory, ServiceError> {
    Ok(Inventory::new(&format!("ext-{set}"))?)
}

/// Apply one extension's objects (no readiness wait: they describe
/// hardware the operators configure in their own time). kiti renders them,
/// so a field the operator's CRD does not know is refused, not dropped.
pub(crate) async fn apply_set(
    client: &KubeClient,
    set: &ObjectSet,
    namespace: &str,
    opts: &DeployOptions,
) -> Result<DeployReport, ServiceError> {
    let inv = inventory(set.name)?;
    let deadline = tokio::time::Instant::now() + APPLY_RETRY;
    loop {
        let objects: Vec<DynamicObject> = set
            .objects
            .iter()
            .map(|o| serde_json::from_value(o.clone()).expect("rendered objects are objects"))
            .collect();
        match apply_inventory(client, &inv, namespace, objects, SetOf::Extension, opts).await {
            Ok(r) => {
                return Ok(DeployReport {
                    service: inv.name().to_owned(),
                    version: env!("CARGO_PKG_VERSION").to_owned(),
                    ready: !opts.dry_run,
                    ..r
                });
            }
            Err(e) if !opts.dry_run && tokio::time::Instant::now() < deadline => {
                tracing::info!(extension = set.name, error = %e, "not accepted yet; retrying");
                let tick = tokio::time::sleep(Duration::from_secs(5));
                match &opts.cancel {
                    Some(c) => tokio::select! {
                        () = tick => {}
                        () = c.cancelled() => return Err(ServiceError::Cancelled),
                    },
                    None => tick.await,
                }
            }
            Err(e) => return Err(e),
        }
    }
}

/// Remove the object sets of extensions the kit no longer has. Returns
/// their inventory names and what removing them did.
pub(crate) async fn prune_sets(
    client: &KubeClient,
    keep: &[&str],
    opts: &mut DeleteOptions,
) -> Result<Vec<(String, Removal)>, ServiceError> {
    let mut removed = Vec::new();
    for name in kiti_extensions::SET_NAMES
        .iter()
        .chain([&crate::tls::ISSUER_SET])
    {
        if !keep.contains(name) {
            let inv = inventory(name)?;
            if let Some(r) = remove_inventory(client, &inv, opts).await? {
                for o in &r.would_delete {
                    opts.expected.deleted(o);
                }
                removed.push((inv.name().to_owned(), r));
            }
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sel(v: serde_json::Value) -> Vec<ServiceSelection> {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn extensions_add_their_services() {
        let ext: Extensions = serde_json::from_value(json!({
            "gpu": {"intel": {}},
            "sriov": {"policies": []},
        }))
        .unwrap();
        let kit = sel(json!([
            {"name": "ingress-nginx"},
            {"name": "cert-manager", "values": {"x": 1}},
        ]));
        let names: Vec<_> = selection(&kit, &ext)
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(
            names,
            [
                "ingress-nginx",
                "cert-manager",
                "node-feature-discovery",
                "intel-device-plugins-operator",
                "sriov-network-operator",
                "multus"
            ]
        );
        assert_eq!(selection(&kit, &Extensions::default()).unwrap(), kit);

        let disabled = sel(json!([{"name": "cert-manager", "enabled": false}]));
        assert!(matches!(
            selection(&disabled, &ext),
            Err(ServiceError::ExtensionNeedsService { service }) if service == "cert-manager"
        ));
    }

    #[test]
    fn certificates_and_extension_values() {
        let kit = sel(json!([
            {"name": "web", "tls": [{"secretName": "t", "dnsNames": ["w"]}]},
            {"name": "node-feature-discovery", "values": {"worker": {"x": 1}}},
        ]));
        let ext: Extensions = serde_json::from_value(json!({"gpu": {"intel": {}}})).unwrap();
        let out = selection(&kit, &ext).unwrap();
        let names: Vec<_> = out.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "web",
                "node-feature-discovery",
                "cert-manager",
                "intel-device-plugins-operator"
            ]
        );
        // Extension values under the kit's.
        let nfd = out[1].values.as_ref().unwrap();
        assert_eq!(nfd["worker"]["x"], 1);
        assert_eq!(nfd["master"]["extraLabelNs"], json!(["gpu.intel.com"]));
        assert!(nfd["worker"]["config"]["sources"]["kernel"]["configOpts"].is_array());

        let off = sel(json!([
            {"name": "cert-manager", "enabled": false},
            {"name": "web", "tls": [{"secretName": "t", "dnsNames": ["w"]}]},
        ]));
        assert!(matches!(
            selection(&off, &Extensions::default()),
            Err(ServiceError::TlsNeedsCertManager { service }) if service == "web"
        ));
    }
}

// SPDX-License-Identifier: Apache-2.0
//! `kiti kit validate`: the kit's service selection against its catalogs.

use kiti_config::{Finding, LoadedKit, Severity};

use crate::{ServiceError, load_catalogs};

fn error(code: &'static str, path: impl Into<String>, message: impl Into<String>) -> Finding {
    Finding {
        severity: Severity::Error,
        code,
        path: path.into(),
        message: message.into(),
    }
}

/// Findings for selections the catalogs cannot satisfy: unknown services
/// or versions, services limited to other cluster providers, services
/// extensions or certificates need but the kit disables, missing
/// dependencies and cycles.
pub fn check_services(loaded: &LoadedKit) -> Vec<Finding> {
    let catalogs = match load_catalogs(loaded) {
        Ok(c) => c,
        Err(e) => {
            return vec![error(
                "service.catalog",
                "spec.services.catalogs",
                e.to_string(),
            )];
        }
    };
    let provider = loaded.kit.spec.cluster.provider_name();
    let entries: Vec<_> = catalogs
        .iter()
        .flat_map(|c| &c.catalog.spec.services)
        .collect();
    let mut out = Vec::new();
    for (i, sel) in loaded.kit.spec.services.selected.iter().enumerate() {
        if !sel.enabled {
            continue;
        }
        let path = format!("spec.services.selected[{i}]");
        let versions: Vec<_> = entries.iter().filter(|e| e.name == sel.name).collect();
        if versions.is_empty() {
            out.push(error(
                "service.unknown",
                format!("{path}.name"),
                format!("`{}` is in no catalog (see `kiti service list`)", sel.name),
            ));
            continue;
        }
        let entry = match &sel.version {
            None => versions[0],
            Some(v) => {
                let Some(e) = versions.iter().find(|e| &e.version == v) else {
                    let available: Vec<&str> =
                        versions.iter().map(|e| e.version.as_str()).collect();
                    out.push(error(
                        "service.version",
                        format!("{path}.version"),
                        format!(
                            "`{}` has no version `{v}` (available: {})",
                            sel.name,
                            available.join(", ")
                        ),
                    ));
                    continue;
                };
                e
            }
        };
        if !entry.providers.is_empty() && !entry.providers.iter().any(|p| p == provider) {
            out.push(error(
                "service.provider",
                format!("{path}.name"),
                format!(
                    "`{}` does not run on `{provider}` clusters (only {})",
                    sel.name,
                    entry.providers.join(", ")
                ),
            ));
        }
    }
    if !out.is_empty() {
        return out;
    }
    // What is left needs the whole plan: extension services, cert-manager
    // for certificates, dependencies.
    if let Err(e) = crate::pipeline::selected(loaded) {
        let (code, path) = match &e {
            ServiceError::ExtensionNeedsService { .. } => ("service.extension", "spec.extensions"),
            ServiceError::TlsNeedsCertManager { .. } => {
                ("service.tls-cert-manager", "spec.services.selected")
            }
            ServiceError::MissingDependency { .. } => {
                ("service.dependency", "spec.services.selected")
            }
            ServiceError::Cycle(_) => ("service.cycle", "spec.services.selected"),
            ServiceError::Provider { .. } => ("service.provider", "spec.extensions"),
            ServiceError::Unknown(_) | ServiceError::UnknownVersion { .. } => {
                ("service.unknown", "spec.extensions")
            }
            _ => ("service.resolve", "spec.services.selected"),
        };
        out.push(error(code, path, e.to_string()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn findings(services: &str, extra: &str) -> Vec<&'static str> {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("kit.yaml");
        std::fs::write(
            &p,
            format!(
                "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: t}}\nspec:\n  \
                 cluster: {{provider: kind}}\n  services: {{selected: {services}}}\n{extra}"
            ),
        )
        .unwrap();
        let loaded = kiti_config::Loader::new().load(&p).unwrap();
        check_services(&loaded)
            .into_iter()
            .map(|f| f.code)
            .collect()
    }

    #[test]
    fn resolvable_selection_has_no_findings() {
        assert!(findings("[{name: cert-manager}, {name: kube-prometheus-stack}]", "").is_empty());
        assert!(
            findings(
                "[{name: ingress-nginx, tls: [{secretName: x, dnsNames: [a.example]}]}]",
                ""
            )
            .is_empty()
        );
    }

    #[test]
    fn reports_each_problem() {
        assert_eq!(findings("[{name: nope}]", ""), ["service.unknown"]);
        assert_eq!(
            findings("[{name: cert-manager, version: '0.1'}]", ""),
            ["service.version"]
        );
        assert_eq!(findings("[{name: rook-ceph}]", ""), ["service.provider"]);
        assert_eq!(
            findings("[{name: kube-prometheus-stack}]", ""),
            ["service.dependency"]
        );
        assert_eq!(
            findings(
                "[{name: node-feature-discovery, enabled: false}]",
                "  extensions: {nodeFeatureDiscovery: {}}\n"
            ),
            ["service.extension"]
        );
        assert_eq!(
            findings(
                "[{name: cert-manager, enabled: false}, {name: ingress-nginx, tls: [{secretName: x, dnsNames: [a]}]}]",
                ""
            ),
            ["service.tls-cert-manager"]
        );
        // Disabled selections are not resolved.
        assert!(findings("[{name: nope, enabled: false}]", "").is_empty());
    }
}

// SPDX-License-Identifier: Apache-2.0
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use kiti_core::SecretRef;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Services installed on the cluster after it is up.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Services {
    /// Service catalogs (paths or URLs). The built-in catalog is always
    /// available; later catalogs override earlier entries by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub catalogs: Vec<String>,
    /// Services to install, in order. Removing an entry uninstalls it on
    /// the next `kiti service deploy`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected: Vec<ServiceSelection>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceSelection {
    /// Catalog entry name.
    pub name: String,
    /// Set to `false` in a layer to drop a service selected below it.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Override the catalog version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    /// YAML files of values, relative to the kit, merged in order over
    /// the catalog defaults and under `values`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values_files: Vec<PathBuf>,
    /// Values merged over the catalog defaults (Helm values for charts).
    /// A map `{kitiSecret: <secret reference>}` anywhere in them (or in
    /// `valuesFiles`) is replaced by the secret at deploy time only:
    /// `adminPassword: {kitiSecret: {env: GRAFANA_PASSWORD}}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<serde_json::Value>,
    /// How long to wait for the service to become ready (`5m`, `90s`).
    #[serde(
        default,
        with = "humantime_serde",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<String>")]
    pub timeout: Option<Duration>,
    /// Certificates issued by cert-manager into the service's namespace
    /// before the service is deployed (cert-manager is selected for you).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tls: Vec<ServiceCertificate>,
}

impl Services {
    /// Whether `name` is selected and enabled.
    pub fn selects(&self, name: &str) -> bool {
        self.selected.iter().any(|s| s.name == name && s.enabled)
    }

    /// RKE2's packaged charts to disable because a catalog service takes
    /// their place (`rke2-ingress-nginx` when `ingress-nginx` is selected):
    /// for `disable` in RKE2's config, or CAPI's
    /// `serverConfig.disableComponents.pluginComponents`.
    pub fn rke2_disabled_charts(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.selects("ingress-nginx") {
            out.push("rke2-ingress-nginx");
        }
        out
    }
}

/// Name of the `ClusterIssuer` kiti creates when cert-manager is deployed,
/// backed by an intermediate CA of the workspace CA.
pub const KITI_CA_ISSUER: &str = "kiti-ca";

/// A cert-manager `Certificate` for a service: a Secret `secretName` of
/// type `kubernetes.io/tls` (`tls.crt`, `tls.key`, `ca.crt`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceCertificate {
    /// Secret (and `Certificate`) name, a DNS-1123 subdomain.
    pub secret_name: String,
    /// DNS subject alternative names; the first is the common name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dns_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ip_addresses: Vec<IpAddr>,
    /// Key usages. Default: `digital signature`, `server auth`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub usages: Vec<CertificateUsage>,
    /// Lifetime (`2160h`); cert-manager renews at two thirds. cert-manager's
    /// default (90 days) when omitted.
    #[serde(
        default,
        with = "humantime_serde",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<String>")]
    pub duration: Option<Duration>,
    /// `ClusterIssuer` to use. Default: [`KITI_CA_ISSUER`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
}

/// Key usages of a service certificate, spelled as cert-manager does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum CertificateUsage {
    #[serde(rename = "digital signature")]
    DigitalSignature,
    #[serde(rename = "key encipherment")]
    KeyEncipherment,
    #[serde(rename = "server auth")]
    ServerAuth,
    #[serde(rename = "client auth")]
    ClientAuth,
}

impl CertificateUsage {
    /// cert-manager's spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DigitalSignature => "digital signature",
            Self::KeyEncipherment => "key encipherment",
            Self::ServerAuth => "server auth",
            Self::ClientAuth => "client auth",
        }
    }
}

fn yes() -> bool {
    true
}

/// Key of a secret placeholder inside service values.
pub const VALUE_SECRET_KEY: &str = "kitiSecret";

/// The secret reference `v` stands for, if it is a placeholder (a map
/// whose only key is [`VALUE_SECRET_KEY`]). `Err` for a malformed one.
pub fn value_secret(v: &serde_json::Value) -> Option<Result<SecretRef, String>> {
    let m = v.as_object().filter(|m| m.len() == 1)?;
    let r = m.get(VALUE_SECRET_KEY)?;
    Some(serde_json::from_value(r.clone()).map_err(|e| e.to_string()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn catalog_ingress_replaces_rke2_ingress() {
        let s: Services =
            serde_json::from_value(json!({"selected": [{"name": "ingress-nginx"}]})).unwrap();
        assert_eq!(s.rke2_disabled_charts(), ["rke2-ingress-nginx"]);
        let off: Services = serde_json::from_value(
            json!({"selected": [{"name": "ingress-nginx", "enabled": false}]}),
        )
        .unwrap();
        assert!(off.rke2_disabled_charts().is_empty());
    }

    #[test]
    fn recognises_secret_placeholders() {
        assert_eq!(
            value_secret(&json!({"kitiSecret": {"env": "PW"}})),
            Some(Ok(SecretRef::Env("PW".into())))
        );
        assert!(matches!(
            value_secret(&json!({"kitiSecret": {"vault": "x"}})),
            Some(Err(_))
        ));
        assert_eq!(value_secret(&json!({"kitiSecret": 1, "other": 2})), None);
        assert_eq!(value_secret(&json!("kitiSecret")), None);
    }
}

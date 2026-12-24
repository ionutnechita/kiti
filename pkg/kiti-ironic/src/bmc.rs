// SPDX-License-Identifier: Apache-2.0
//! Kit BMC settings → Ironic driver, interfaces and `driver_info`.
//!
//! Address forms (the scheme picks the transport; `protocol` the driver):
//! - `redfish://host[:port]/redfish/v1/Systems/<id>` (HTTPS),
//!   `redfish+https://…`, `redfish+http://…` (plain HTTP, labs only),
//!   also `redfish-virtualmedia…://` and plain `https://` / `http://`;
//! - `ipmi://host[:port]`.

use kiti_api::v1alpha1::{Bmc, BmcProtocol};
use secrecy::{ExposeSecret, SecretString};
use serde_json::{Value, json};
use url::Url;

use crate::IronicError;

/// Ironic driver selection for one node.
#[derive(Debug)]
pub struct DriverConfig {
    pub driver: &'static str,
    pub boot_interface: &'static str,
    /// Contains the BMC password: never log it.
    pub driver_info: Value,
}

fn bad(address: &str, why: &str) -> IronicError {
    IronicError::BmcAddress {
        address: address.to_owned(),
        reason: why.to_owned(),
    }
}

/// Map `bmc` (with its resolved `password`) to Ironic settings.
pub fn driver_config(bmc: &Bmc, password: &SecretString) -> Result<DriverConfig, IronicError> {
    let addr = bmc.address.as_str();
    let url = Url::parse(addr).map_err(|e| bad(addr, &e.to_string()))?;
    let host = url
        .host_str()
        .ok_or_else(|| bad(addr, "no host"))?
        .to_owned();
    let (family, transport) = match url.scheme().split_once('+') {
        Some((f, t)) => (f, Some(t)),
        None => (url.scheme(), None),
    };
    let pw = password.expose_secret();
    match bmc.protocol {
        BmcProtocol::Redfish | BmcProtocol::RedfishVirtualmedia => {
            let tls = match (family, transport) {
                ("redfish" | "redfish-virtualmedia", None | Some("https")) | ("https", None) => {
                    true
                }
                ("redfish" | "redfish-virtualmedia", Some("http")) | ("http", None) => false,
                _ => return Err(bad(addr, "expected a redfish:// address for a Redfish BMC")),
            };
            let system = url.path();
            if system.len() <= 1 {
                return Err(bad(
                    addr,
                    "missing the system path (/redfish/v1/Systems/<id>)",
                ));
            }
            let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
            let mut info = json!({
                "redfish_address": format!("{}://{host}{port}", if tls { "https" } else { "http" }),
                "redfish_system_id": system,
                "redfish_username": bmc.username,
                "redfish_password": pw,
                // Sessions are optional in Redfish; basic auth always works.
                "redfish_auth_type": "basic",
            });
            if tls && bmc.insecure {
                info["redfish_verify_ca"] = json!(false);
            }
            let virtual_media = bmc.protocol == BmcProtocol::RedfishVirtualmedia;
            Ok(DriverConfig {
                driver: "redfish",
                boot_interface: if virtual_media {
                    "redfish-virtual-media"
                } else {
                    "ipxe"
                },
                driver_info: info,
            })
        }
        BmcProtocol::Ipmi => {
            if family != "ipmi" || transport.is_some() {
                return Err(bad(addr, "expected ipmi://host[:port] for an IPMI BMC"));
            }
            let mut info = json!({
                "ipmi_address": host.trim_start_matches('[').trim_end_matches(']'),
                "ipmi_username": bmc.username,
                "ipmi_password": pw,
            });
            if let Some(p) = url.port() {
                info["ipmi_port"] = json!(p);
            }
            Ok(DriverConfig {
                driver: "ipmi",
                boot_interface: "ipxe",
                driver_info: info,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiti_api::SecretRef;

    fn bmc(address: &str, protocol: BmcProtocol, insecure: bool) -> Bmc {
        Bmc {
            address: address.into(),
            protocol,
            username: "admin".into(),
            password: SecretRef::Env("X".into()),
            insecure,
        }
    }

    fn cfg(
        address: &str,
        protocol: BmcProtocol,
        insecure: bool,
    ) -> Result<DriverConfig, IronicError> {
        driver_config(&bmc(address, protocol, insecure), &SecretString::from("pw"))
    }

    #[test]
    fn redfish_https_verifies_by_default() {
        let c = cfg(
            "redfish://10.0.0.10/redfish/v1/Systems/1",
            BmcProtocol::Redfish,
            false,
        )
        .unwrap();
        assert_eq!(c.driver, "redfish");
        assert_eq!(c.boot_interface, "ipxe");
        assert_eq!(c.driver_info["redfish_address"], "https://10.0.0.10");
        assert_eq!(c.driver_info["redfish_system_id"], "/redfish/v1/Systems/1");
        assert_eq!(c.driver_info["redfish_password"], "pw");
        assert!(c.driver_info.get("redfish_verify_ca").is_none());

        let c = cfg(
            "redfish+https://10.0.0.10:8443/redfish/v1/Systems/1",
            BmcProtocol::Redfish,
            true,
        )
        .unwrap();
        assert_eq!(c.driver_info["redfish_address"], "https://10.0.0.10:8443");
        assert_eq!(c.driver_info["redfish_verify_ca"], false);
    }

    #[test]
    fn redfish_plain_http_lab() {
        let c = cfg(
            "redfish+http://172.30.61.2:8000/redfish/v1/Systems/bm-1",
            BmcProtocol::Redfish,
            false,
        )
        .unwrap();
        assert_eq!(c.driver_info["redfish_address"], "http://172.30.61.2:8000");
        assert_eq!(
            c.driver_info["redfish_system_id"],
            "/redfish/v1/Systems/bm-1"
        );
    }

    #[test]
    fn virtual_media_and_ipmi() {
        let c = cfg(
            "redfish-virtualmedia://10.0.0.10/redfish/v1/Systems/1",
            BmcProtocol::RedfishVirtualmedia,
            false,
        )
        .unwrap();
        assert_eq!(c.boot_interface, "redfish-virtual-media");
        let c = cfg("ipmi://10.0.0.20:6230", BmcProtocol::Ipmi, false).unwrap();
        assert_eq!(c.driver, "ipmi");
        assert_eq!(c.driver_info["ipmi_address"], "10.0.0.20");
        assert_eq!(c.driver_info["ipmi_port"], 6230);
    }

    #[test]
    fn mismatches_are_rejected() {
        assert!(cfg("ipmi://10.0.0.20", BmcProtocol::Redfish, false).is_err());
        assert!(cfg("redfish://10.0.0.10", BmcProtocol::Redfish, false).is_err());
        assert!(cfg("redfish://10.0.0.10/x", BmcProtocol::Ipmi, false).is_err());
        assert!(cfg("not a url", BmcProtocol::Redfish, false).is_err());
    }
}

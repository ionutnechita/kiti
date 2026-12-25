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
    /// Interfaces set besides the driver's defaults
    /// (`management_interface`, `power_interface`).
    pub interfaces: &'static [(&'static str, &'static str)],
    /// Contains the BMC password: never log it.
    pub driver_info: Value,
}

impl DriverConfig {
    /// A machine without a BMC: Ironic's `manual-management` hardware
    /// type, with no-op power (`fake`) and boot device (`noop`) control.
    /// Someone powers the machine on, with network boot, when it waits
    /// for the deploy ramdisk; the ramdisk powers it off once the image is
    /// written.
    pub fn manual() -> Self {
        Self {
            driver: "manual-management",
            boot_interface: "ipxe",
            interfaces: MANUAL_INTERFACES,
            driver_info: json!({}),
        }
    }

    /// Whether this is [`Self::manual`] (nobody but a person can power the
    /// machine).
    pub fn is_manual(&self) -> bool {
        self.driver == "manual-management"
    }

    /// Verify the BMC's TLS certificate against the CA bundle at `path`
    /// (inside the Ironic container). IPMI has no TLS: ignored.
    pub fn set_ca_file(&mut self, path: &str) {
        let key = match self.driver {
            "redfish" | "idrac" => "redfish_verify_ca",
            "irmc" => "irmc_verify_ca",
            _ => return,
        };
        self.driver_info[key] = json!(path);
    }
}

/// Mount point of the BMC CA bundles in the Ironic container.
pub const BMC_CA_DIR: &str = "/certs/bmc";

const MANUAL_INTERFACES: &[(&str, &str)] = &[
    ("management_interface", "noop"),
    ("power_interface", "fake"),
];

const IDRAC_INTERFACES: &[(&str, &str)] = &[
    ("management_interface", "idrac-redfish"),
    ("power_interface", "idrac-redfish"),
];

fn bad(address: &str, why: &str) -> IronicError {
    IronicError::BmcAddress {
        address: address.to_owned(),
        reason: why.to_owned(),
    }
}

/// Map `bmc` (with its resolved `password`) to Ironic settings.
///
/// | `protocol` | driver | boot interface |
/// |---|---|---|
/// | `redfish`, `ilo5-redfish` | `redfish` | `ipxe` |
/// | `redfish-virtualmedia` | `redfish` | `redfish-virtual-media` |
/// | `idrac-redfish` | `idrac` (Redfish management and power) | `ipxe` |
/// | `idrac-virtualmedia` | `idrac` | `idrac-redfish-virtual-media` |
/// | `irmc` | `irmc` | `ipxe` |
/// | `ipmi` | `ipmi` | `ipxe` |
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
    let p = bmc.protocol;
    match p {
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
                interfaces: &[],
                driver_info: info,
            })
        }
        BmcProtocol::Irmc => {
            if family != "irmc" || transport.is_some() {
                return Err(bad(addr, "expected irmc://host[:port] for an iRMC BMC"));
            }
            let mut info = json!({
                "irmc_address": host.trim_start_matches('[').trim_end_matches(']'),
                "irmc_port": url.port().unwrap_or(443),
                "irmc_username": bmc.username,
                "irmc_password": pw,
                "irmc_auth_method": "basic",
            });
            if bmc.insecure {
                info["irmc_verify_ca"] = json!(false);
            }
            Ok(DriverConfig {
                driver: "irmc",
                boot_interface: "ipxe",
                interfaces: &[],
                driver_info: info,
            })
        }
        _ => {
            let own = p.scheme();
            let tls = match (family, transport) {
                (f, None | Some("https")) if f == own || f == "redfish" => true,
                ("https", None) => true,
                (f, Some("http")) if f == own || f == "redfish" => false,
                ("http", None) => false,
                _ => {
                    return Err(bad(
                        addr,
                        &format!("expected a {own}:// (or redfish://) address for this BMC"),
                    ));
                }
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
            let (driver, boot_interface, interfaces) = match p {
                BmcProtocol::RedfishVirtualmedia => ("redfish", "redfish-virtual-media", &[][..]),
                BmcProtocol::IdracRedfish => ("idrac", "ipxe", IDRAC_INTERFACES),
                BmcProtocol::IdracVirtualmedia => {
                    ("idrac", "idrac-redfish-virtual-media", IDRAC_INTERFACES)
                }
                _ => ("redfish", "ipxe", &[][..]),
            };
            Ok(DriverConfig {
                driver,
                boot_interface,
                interfaces,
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
            ca_file: None,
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
    fn vendor_drivers() {
        let c = cfg(
            "idrac-redfish://10.0.0.30/redfish/v1/Systems/System.Embedded.1",
            BmcProtocol::IdracRedfish,
            false,
        )
        .unwrap();
        assert_eq!((c.driver, c.boot_interface), ("idrac", "ipxe"));
        assert_eq!(c.interfaces, IDRAC_INTERFACES);
        assert_eq!(c.driver_info["redfish_address"], "https://10.0.0.30");
        let c = cfg(
            "redfish://10.0.0.30/redfish/v1/Systems/System.Embedded.1",
            BmcProtocol::IdracVirtualmedia,
            false,
        )
        .unwrap();
        assert_eq!(c.boot_interface, "idrac-redfish-virtual-media");
        let mut c = cfg(
            "ilo5-redfish://10.0.0.31/redfish/v1/Systems/1",
            BmcProtocol::Ilo5Redfish,
            false,
        )
        .unwrap();
        assert_eq!((c.driver, c.boot_interface), ("redfish", "ipxe"));
        c.set_ca_file("/certs/bmc/n1.crt");
        assert_eq!(c.driver_info["redfish_verify_ca"], "/certs/bmc/n1.crt");
        let mut c = cfg("irmc://10.0.0.32", BmcProtocol::Irmc, true).unwrap();
        assert_eq!(c.driver, "irmc");
        assert_eq!(c.driver_info["irmc_port"], 443);
        assert_eq!(c.driver_info["irmc_verify_ca"], false);
        c.set_ca_file("/certs/bmc/n2.crt");
        assert_eq!(c.driver_info["irmc_verify_ca"], "/certs/bmc/n2.crt");
        let mut c = cfg("ipmi://10.0.0.20", BmcProtocol::Ipmi, false).unwrap();
        c.set_ca_file("/x");
        assert!(c.driver_info.get("redfish_verify_ca").is_none());
        // Another vendor's scheme is refused.
        assert!(
            cfg(
                "ilo5-redfish://h/redfish/v1/Systems/1",
                BmcProtocol::IdracRedfish,
                false
            )
            .is_err()
        );
        assert!(cfg("irmc+https://h", BmcProtocol::Irmc, false).is_err());
    }

    #[test]
    fn manual_management() {
        let mut c = DriverConfig::manual();
        assert!(c.is_manual());
        assert_eq!((c.driver, c.boot_interface), ("manual-management", "ipxe"));
        assert!(c.interfaces.contains(&("power_interface", "fake")));
        assert!(c.interfaces.contains(&("management_interface", "noop")));
        c.set_ca_file("/x");
        assert_eq!(c.driver_info, json!({}));
        assert!(
            !cfg("ipmi://10.0.0.20", BmcProtocol::Ipmi, false)
                .unwrap()
                .is_manual()
        );
    }

    #[test]
    fn mismatches_are_rejected() {
        assert!(cfg("ipmi://10.0.0.20", BmcProtocol::Redfish, false).is_err());
        assert!(cfg("redfish://10.0.0.10", BmcProtocol::Redfish, false).is_err());
        assert!(cfg("redfish://10.0.0.10/x", BmcProtocol::Ipmi, false).is_err());
        assert!(cfg("not a url", BmcProtocol::Redfish, false).is_err());
    }
}

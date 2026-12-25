// SPDX-License-Identifier: Apache-2.0
//! The three Ironic containers (pure: specs only).
//!
//! All use host networking on the provisioning interface:
//! - `ironic`: API + conductor in one process on a unix socket in the
//!   shared directory (no JSON-RPC, `SQLite` state that is recreated at each
//!   start), no automated cleaning, no fast track;
//! - `httpd`: TLS + HTTP basic auth in front of the API on
//!   `<address>:6385`, OS images over TLS at `/images/` on that port, and
//!   plain HTTP on `<address>:6180` for what iPXE fetches (boot scripts,
//!   deploy kernel and ramdisk) — stock iPXE firmware has no CA for us;
//! - `dnsmasq`: DHCP (only for the kit's MACs when given) and TFTP for the
//!   iPXE binaries.
//!
//! The deploy ramdisk gets the kiti CA injected and verifies the API and
//! image downloads (`ipa-insecure=0`).

use std::net::IpAddr;
use std::path::PathBuf;

use kiti_api::v1alpha1::ProvisioningNetwork;
use kiti_container::{BindMount, ContainerSpec, Network, Relabel};

use crate::release::IRONIC_IMAGE;

/// Default Ironic API port (TLS, basic auth), also serving `/images/` over
/// TLS; the kit may change it (`ironicApiPort`).
pub const API_PORT: u16 = kiti_api::v1alpha1::DEFAULT_IRONIC_API_PORT;
/// Default plain HTTP port for iPXE: boot scripts, deploy kernel and
/// ramdisk (`ironicHttpPort`).
pub const HTTP_PORT: u16 = kiti_api::v1alpha1::DEFAULT_IRONIC_HTTP_PORT;

/// Kernel arguments for the deploy ramdisk: logs on the serial console too.
const KERNEL_PARAMS: &str = "console=tty0 console=ttyS0,115200n8";

/// Writable scratch space: the image keeps no state on its root filesystem.
const SCRATCH: &str = "rw,nosuid,nodev,size=256m,mode=1777";

/// Host directories mounted into the containers.
#[derive(Clone, Debug)]
#[allow(clippy::struct_field_names)]
pub(crate) struct Layout {
    /// `/shared` of ironic and httpd: served files, unix socket, logs.
    pub shared_dir: PathBuf,
    /// PKI bundle with `tls.crt`, `tls.key`, `ca.crt`.
    pub tls_dir: PathBuf,
    /// Holds `htpasswd`.
    pub auth_dir: PathBuf,
    /// CA bundles of the BMCs (`<node>.crt`), mounted at
    /// [`crate::BMC_CA_DIR`] in the ironic container.
    pub bmc_ca_dir: PathBuf,
}

/// What the containers are configured with.
#[derive(Clone, Debug)]
pub(crate) struct Settings<'a> {
    pub workspace_id: &'a str,
    pub network: &'a ProvisioningNetwork,
    /// MACs DHCP answers; empty answers every client on the interface.
    pub macs: &'a [String],
    /// `uid:gid` that owns the workspace (ironic and httpd run as it).
    pub user: &'a str,
}

pub fn container_names(workspace_id: &str) -> [String; 3] {
    [
        format!("kiti-ironic-{workspace_id}"),
        format!("kiti-ironic-httpd-{workspace_id}"),
        format!("kiti-ironic-dnsmasq-{workspace_id}"),
    ]
}

fn url_host(a: IpAddr) -> String {
    match a {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => format!("[{v6}]"),
    }
}

/// `https://<address>:<api port>`.
pub(crate) fn api_url(network: &ProvisioningNetwork) -> String {
    format!(
        "https://{}:{}",
        url_host(network.address),
        network.api_port()
    )
}

/// `http://<address>:<http port>`.
pub(crate) fn http_url(network: &ProvisioningNetwork) -> String {
    format!(
        "http://{}:{}",
        url_host(network.address),
        network.http_port()
    )
}

fn base(name: &str, entrypoint: &str, s: &Settings<'_>) -> ContainerSpec {
    ContainerSpec::new(name, IRONIC_IMAGE, s.workspace_id)
        .entrypoint([entrypoint])
        .network_mode(Network::Host)
        .env("PROVISIONING_INTERFACE", &s.network.interface)
        .env("IRONIC_IP", s.network.address.to_string())
        .env("LISTEN_ALL_INTERFACES", "false")
        .env("HTTP_PORT", s.network.http_port().to_string())
        .env("IRONIC_LISTEN_PORT", s.network.api_port().to_string())
        .env("IRONIC_ACCESS_PORT", s.network.api_port().to_string())
        .env("IRONIC_REVERSE_PROXY_SETUP", "true")
        .env("IRONIC_PRIVATE_PORT", "unix")
        .env("IRONIC_FAST_TRACK", "false")
        .tmpfs_with("/conf", SCRATCH)
        .tmpfs_with("/data", SCRATCH)
        .tmpfs_with("/tmp", SCRATCH)
}

fn with_tls(spec: ContainerSpec, l: &Layout) -> ContainerSpec {
    let ro = |src: PathBuf, dst: &str| BindMount::new(src, dst).relabel(Relabel::Shared);
    spec.bind(
        BindMount::new(&l.shared_dir, "/shared")
            .read_write()
            .relabel(Relabel::Shared),
    )
    .bind(ro(l.tls_dir.join("tls.crt"), "/certs/ironic/tls.crt"))
    .bind(ro(l.tls_dir.join("tls.key"), "/certs/ironic/tls.key"))
    .bind(ro(l.tls_dir.join("ca.crt"), "/certs/ca/ironic/tls.crt"))
    .bind(ro(l.auth_dir.clone(), "/auth/ironic"))
}

/// API + conductor.
pub(crate) fn ironic_container(l: &Layout, s: &Settings<'_>) -> ContainerSpec {
    let [name, _, _] = container_names(s.workspace_id);
    with_tls(base(&name, "/bin/runironic", s), l)
        .bind(BindMount::new(&l.bmc_ca_dir, crate::BMC_CA_DIR).relabel(Relabel::Shared))
        .user(s.user)
        .env("IRONIC_AUTOMATED_CLEAN", "false")
        .env("IRONIC_IPA_INSECURE", "0")
        .env("IRONIC_INSECURE", "false")
        // Inject the CA into the ramdisk and verify image URLs with it.
        .env("WEBSERVER_CACERT_FILE", "/certs/ca/ironic/tls.crt")
        .env("IRONIC_KERNEL_PARAMS", KERNEL_PARAMS)
        .env("NUMWORKERS", "1")
}

/// TLS reverse proxy for the API, image and iPXE file server.
pub(crate) fn httpd_container(l: &Layout, s: &Settings<'_>) -> ContainerSpec {
    let [_, name, _] = container_names(s.workspace_id);
    with_tls(base(&name, "/bin/runhttpd", s), l).user(s.user)
}

/// DHCP and TFTP. Root with only the network capabilities it needs; its
/// files live in its own scratch space.
pub(crate) fn dnsmasq_container(s: &Settings<'_>) -> ContainerSpec {
    let [_, _, name] = container_names(s.workspace_id);
    let n = s.network;
    let mut spec = base(&name, "/bin/rundnsmasq", s)
        .tmpfs_with("/shared", SCRATCH)
        .cap_add("NET_ADMIN")
        .cap_add("NET_RAW")
        .cap_add("NET_BIND_SERVICE")
        .cap_add("SETUID")
        .cap_add("SETGID")
        .env("DHCP_RANGE", format!("{},{}", n.range_start, n.range_end));
    if let Some(gw) = n.gateway {
        spec = spec.env("GATEWAY_IP", gw.to_string());
    }
    if !s.macs.is_empty() {
        spec = spec
            .env("DHCP_HOSTS", s.macs.join(";"))
            .env("DHCP_IGNORE", "tag:!known");
    }
    spec
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network() -> ProvisioningNetwork {
        ProvisioningNetwork {
            interface: "prov0".into(),
            address: "172.30.61.1".parse().unwrap(),
            range_start: "172.30.61.100".parse().unwrap(),
            range_end: "172.30.61.199".parse().unwrap(),
            gateway: Some("172.30.61.1".parse().unwrap()),
            prefix_length: None,
            ironic_api_port: None,
            ironic_http_port: None,
        }
    }

    fn layout() -> Layout {
        Layout {
            shared_dir: "/w/.kiti/ironic/shared".into(),
            tls_dir: "/w/.kiti/pki/ironic".into(),
            bmc_ca_dir: "/w/.kiti/ironic/bmc-ca".into(),
            auth_dir: "/w/.kiti/ironic/auth".into(),
        }
    }

    fn body(spec: &ContainerSpec) -> serde_json::Value {
        spec.validate().unwrap();
        serde_json::to_value(spec.create_body().unwrap()).unwrap()
    }

    fn env(b: &serde_json::Value) -> Vec<String> {
        b["Env"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn urls() {
        let n = network();
        assert_eq!(api_url(&n), "https://172.30.61.1:6385");
        assert_eq!(http_url(&n), "http://172.30.61.1:6180");
        let mut v6 = n;
        v6.address = "fd00::1".parse().unwrap();
        assert_eq!(api_url(&v6), "https://[fd00::1]:6385");
        v6.ironic_api_port = Some(16385);
        v6.ironic_http_port = Some(8080);
        assert_eq!(api_url(&v6), "https://[fd00::1]:16385");
        assert_eq!(http_url(&v6), "http://[fd00::1]:8080");
    }

    #[test]
    fn ironic_runs_unprivileged_with_tls_and_verifying_ramdisk() {
        let n = network();
        let s = Settings {
            workspace_id: "abc",
            network: &n,
            macs: &[],
            user: "1000:1000",
        };
        let b = body(&ironic_container(&layout(), &s));
        let host = &b["HostConfig"];
        assert_eq!(host["NetworkMode"], "host");
        assert_eq!(host["ReadonlyRootfs"], true);
        assert_eq!(host["Privileged"], false);
        assert!(host["CapAdd"].is_null());
        assert_eq!(b["User"], "1000:1000");
        let e = env(&b);
        for want in [
            "IRONIC_IPA_INSECURE=0",
            "IRONIC_AUTOMATED_CLEAN=false",
            "IRONIC_REVERSE_PROXY_SETUP=true",
            "LISTEN_ALL_INTERFACES=false",
            "PROVISIONING_INTERFACE=prov0",
            "IRONIC_IP=172.30.61.1",
            "WEBSERVER_CACERT_FILE=/certs/ca/ironic/tls.crt",
        ] {
            assert!(e.iter().any(|x| x == want), "{want} in {e:?}");
        }
        let binds: Vec<&str> = host["Binds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(binds.contains(&"/w/.kiti/ironic/shared:/shared:rw,z"));
        assert!(binds.contains(&"/w/.kiti/pki/ironic/tls.key:/certs/ironic/tls.key:ro,z"));
        assert!(binds.iter().all(|b| !b.contains("/ca/ca.key")));
    }

    #[test]
    fn dnsmasq_serves_only_known_macs() {
        let n = network();
        let macs = vec![
            "52:54:00:00:00:01".to_owned(),
            "52:54:00:00:00:02".to_owned(),
        ];
        let s = Settings {
            workspace_id: "abc",
            network: &n,
            macs: &macs,
            user: "1000:1000",
        };
        let b = body(&dnsmasq_container(&s));
        let e = env(&b);
        assert!(e.contains(&"DHCP_RANGE=172.30.61.100,172.30.61.199".to_owned()));
        assert!(e.contains(&"DHCP_HOSTS=52:54:00:00:00:01;52:54:00:00:00:02".to_owned()));
        assert!(e.contains(&"DHCP_IGNORE=tag:!known".to_owned()));
        assert!(e.contains(&"GATEWAY_IP=172.30.61.1".to_owned()));
        let caps = b["HostConfig"]["CapAdd"].as_array().unwrap();
        assert!(caps.iter().any(|c| c == "NET_ADMIN"));
        assert!(b["HostConfig"]["Binds"].is_null(), "no host files");
        assert_eq!(b["HostConfig"]["Privileged"], false);

        let all = Settings { macs: &[], ..s };
        let e = env(&body(&dnsmasq_container(&all)));
        assert!(!e.iter().any(|x| x.starts_with("DHCP_IGNORE")));
    }

    #[test]
    fn names_are_per_workspace() {
        let [a, h, d] = container_names("x1");
        assert_eq!(a, "kiti-ironic-x1");
        assert_eq!(h, "kiti-ironic-httpd-x1");
        assert_eq!(d, "kiti-ironic-dnsmasq-x1");
    }
}

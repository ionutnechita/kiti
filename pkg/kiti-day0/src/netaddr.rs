// SPDX-License-Identifier: Apache-2.0
//! The provisioning address on the Day-0 host's interface.
//!
//! When the interface lacks the address, kiti adds it from a short-lived
//! container in the host network namespace with only `NET_ADMIN` (the
//! privilege the DHCP container already has), and records that in
//! `.kiti/run/provisioning-address.json`. Only a recorded address is
//! removed again (when Ironic stops, or at `kiti deinit`); an address the
//! operator configured is never touched.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kiti_container::{
    ContainerSpec, ContainerStatus, Network, PullPolicy, RestartPolicy, Runtime, RuntimePreference,
};
use kiti_core::Workspace;
use kiti_exec::{Cmd, Local, Transport};
use serde::{Deserialize, Serialize};

use crate::Day0Error;
use crate::error::io;

/// File (below the workspace run dir) recording an address kiti added.
pub const ADDED_ADDRESS_FILE: &str = "provisioning-address.json";

/// An address kiti put on a host interface.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddedAddress {
    pub interface: String,
    pub address: IpAddr,
    pub prefix: u8,
    /// Image (with `ip`) the change ran from; used again to undo it.
    pub image: String,
}

fn record_path(ws: &Workspace) -> PathBuf {
    ws.run_dir().join(ADDED_ADDRESS_FILE)
}

/// Addresses (with prefix lengths) in `ip -j addr show dev <i>` output;
/// `None` when the output is not that.
pub(crate) fn parse_addresses(json: &str) -> Option<Vec<(IpAddr, u8)>> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let i = v.as_array()?.first()?;
    Some(
        i["addr_info"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| {
                        let ip = x["local"].as_str()?.parse().ok()?;
                        let len = u8::try_from(x["prefixlen"].as_u64()?).ok()?;
                        Some((ip, len))
                    })
                    .collect()
            })
            .unwrap_or_default(),
    )
}

/// `ip addr add|del <address>/<prefix> dev <interface>` (argv).
pub(crate) fn ip_argv(action: &str, a: &AddedAddress) -> Vec<String> {
    vec![
        "addr".into(),
        action.into(),
        format!("{}/{}", a.address, a.prefix),
        "dev".into(),
        a.interface.clone(),
    ]
}

/// The helper container: host network, `NET_ADMIN` only, no restart.
pub(crate) fn helper_spec(
    name: &str,
    ws_id: &str,
    image: &str,
    argv: Vec<String>,
) -> ContainerSpec {
    ContainerSpec::new(name, image, ws_id)
        .entrypoint(["ip"])
        .cmd(argv)
        .network_mode(Network::Host)
        .cap_add("NET_ADMIN")
        .restart(RestartPolicy::No)
}

async fn addresses(interface: &str) -> Result<Vec<(IpAddr, u8)>, Day0Error> {
    let cmd =
        Cmd::new(["ip", "-j", "addr", "show", "dev", interface]).timeout(Duration::from_secs(10));
    let out = Local::default().exec(&cmd).await?;
    if !out.success() {
        return Err(Day0Error::NoInterface(interface.to_owned()));
    }
    parse_addresses(&out.stdout_str()).ok_or_else(|| Day0Error::NoInterface(interface.to_owned()))
}

async fn run_ip(ws: &Workspace, a: &AddedAddress, action: &'static str) -> Result<(), Day0Error> {
    let runtime = Runtime::connect(RuntimePreference::Docker).await?;
    runtime
        .ensure_image(&a.image, PullPolicy::IfNotPresent, None)
        .await?;
    let name = format!("kiti-netaddr-{}", ws.id());
    let spec = helper_spec(&name, &ws.id(), &a.image, ip_argv(action, a));
    runtime.remove(&name, true).await?;
    runtime.ensure_running(&spec).await?;
    let status = loop {
        let s = runtime.inspect_state(&name).await?;
        if matches!(s.status, ContainerStatus::Exited | ContainerStatus::Dead) {
            break s;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let logs = runtime.logs_tail(&name, 10).await.unwrap_or_default();
    runtime.remove(&name, true).await?;
    if status.exit_code == Some(0) {
        Ok(())
    } else {
        Err(Day0Error::AddressChange {
            action: if action == "add" { "add" } else { "remove" },
            address: format!("{}/{}", a.address, a.prefix),
            interface: a.interface.clone(),
            reason: logs.trim().to_owned(),
        })
    }
}

/// Make sure `interface` carries `address`: add it (from a container of
/// `image`, which has `ip`) and record that when it is missing. Returns
/// whether kiti added it now.
pub async fn ensure_provisioning_address(
    ws: &Workspace,
    interface: &str,
    address: IpAddr,
    prefix: u8,
    image: &str,
) -> Result<bool, Day0Error> {
    if addresses(interface)
        .await?
        .iter()
        .any(|(a, _)| *a == address)
    {
        return Ok(false);
    }
    let added = AddedAddress {
        interface: interface.to_owned(),
        address,
        prefix,
        image: image.to_owned(),
    };
    tracing::info!(%interface, %address, prefix, "adding the provisioning address");
    // Recorded first: an interrupted run still knows to undo it.
    write_record(ws, &added)?;
    run_ip(ws, &added, "add").await?;
    Ok(true)
}

fn write_record(ws: &Workspace, a: &AddedAddress) -> Result<(), Day0Error> {
    let p = record_path(ws);
    let dir = ws.run_dir();
    kiti_core::fs::ensure_dir(&dir, kiti_core::fs::MODE_DIR_PRIVATE).map_err(io(&dir))?;
    let data = serde_json::to_vec_pretty(a).expect("record serializes");
    kiti_core::fs::write_atomic(&p, &data, kiti_core::fs::MODE_PUBLIC).map_err(io(&p))
}

fn read_record(p: &Path) -> Option<AddedAddress> {
    serde_json::from_slice(&std::fs::read(p).ok()?).ok()
}

/// Remove the address kiti added (if it did) and forget it. Idempotent;
/// returns what was removed.
pub async fn remove_added_address(ws: &Workspace) -> Result<Option<AddedAddress>, Day0Error> {
    let p = record_path(ws);
    let Some(added) = read_record(&p) else {
        return Ok(None);
    };
    let present = addresses(&added.interface)
        .await
        .is_ok_and(|v| v.iter().any(|(a, _)| *a == added.address));
    if present {
        tracing::info!(interface = %added.interface, address = %added.address, "removing the provisioning address kiti added");
        run_ip(ws, &added, "del").await?;
    }
    match std::fs::remove_file(&p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(&p)(e)),
        _ => Ok(Some(added)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn added() -> AddedAddress {
        AddedAddress {
            interface: "prov0".into(),
            address: "172.22.0.1".parse().unwrap(),
            prefix: 24,
            image: "quay.io/x/ironic@sha256:00".into(),
        }
    }

    #[test]
    fn argv_and_helper() {
        assert_eq!(
            ip_argv("add", &added()),
            ["addr", "add", "172.22.0.1/24", "dev", "prov0"]
        );
        let spec = helper_spec("n", "ws", "img@sha256:00", ip_argv("del", &added()));
        spec.validate().unwrap();
        let b = serde_json::to_value(spec.create_body().unwrap()).unwrap();
        assert_eq!(b["HostConfig"]["NetworkMode"], "host");
        assert_eq!(b["HostConfig"]["CapAdd"], serde_json::json!(["NET_ADMIN"]));
        assert_eq!(b["HostConfig"]["Privileged"], false);
        assert_eq!(b["Entrypoint"], serde_json::json!(["ip"]));
        assert_eq!(
            b["Cmd"],
            serde_json::json!(["addr", "del", "172.22.0.1/24", "dev", "prov0"])
        );
    }

    #[test]
    fn parses_ip_json() {
        let j = r#"[{"ifname":"prov0","operstate":"UP","addr_info":[
            {"family":"inet","local":"172.22.0.1","prefixlen":24},
            {"family":"inet6","local":"fe80::1","prefixlen":64}]}]"#;
        let a = parse_addresses(j).unwrap();
        assert_eq!(a.len(), 2);
        assert_eq!(a[0], ("172.22.0.1".parse().unwrap(), 24));
        assert_eq!(parse_addresses(r#"[{"ifname":"x"}]"#).unwrap(), []);
        assert!(parse_addresses("garbage").is_none());
    }

    #[tokio::test]
    async fn nothing_recorded_nothing_removed() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::new(d.path());
        assert!(remove_added_address(&ws).await.unwrap().is_none());
        write_record(&ws, &added()).unwrap();
        assert_eq!(read_record(&record_path(&ws)), Some(added()));
    }
}

// SPDX-License-Identifier: Apache-2.0
//! Manual check against the bare-metal lab (`cargo xtask bmc up`): start
//! Ironic, enroll one Redfish node, deploy an image, then (with `--cleanup`)
//! undeploy, delete and stop Ironic.
//!
//! ```text
//! cargo run -p kiti-ironic --example lab-deploy -- WORKSPACE INTERFACE ADDRESS \
//!     BMC_ADDRESS BMC_PASSWORD_FILE MAC IMAGE SHA256 [--cleanup]
//! ```

use std::time::Duration;

use kiti_api::v1alpha1::{Bmc, BmcProtocol, ProvisioningNetwork};
use kiti_core::{SecretRef, Workspace};
use kiti_ironic::{Ironic, IronicClient};
use serde_json::json;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    kiti_core::tls::ensure_crypto_provider();
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [ws, iface, addr, bmc_addr, pw_file, mac, image, sha, ..] = a.as_slice() else {
        return Err("usage: WORKSPACE INTERFACE ADDRESS BMC_ADDRESS BMC_PASSWORD_FILE MAC IMAGE SHA256 [--cleanup]".into());
    };
    let ws = Workspace::new(ws);
    std::fs::create_dir_all(ws.state_dir())?;
    kiti_pki::Pki::for_workspace(&ws).ensure_ca(&kiti_pki::CaOptions::default())?;
    let address: std::net::IpAddr = addr.parse()?;
    let o = address.to_string();
    let prefix = o.rsplit_once('.').map_or("", |p| p.0);
    let network = ProvisioningNetwork {
        interface: iface.clone(),
        address,
        range_start: format!("{prefix}.100").parse()?,
        range_end: format!("{prefix}.199").parse()?,
        gateway: Some(address),
        prefix_length: None,
        ironic_api_port: None,
        ironic_http_port: None,
    };
    let ironic = Ironic::new(&ws, &network).with_macs([mac.clone()]);
    let access = kiti_day0::RegistryAccess {
        host: String::new(),
        ca_pem: None,
        credentials: kiti_registry::Credentials {
            username: String::new(),
            password: String::new().into(),
        },
        backend: kiti_api::v1alpha1::RegistryBackend::Zot,
        upstream: kiti_day0::Upstream::default(),
        mirrors: std::collections::BTreeSet::new(),
        mirrors_file: None,
    };
    let endpoint = ironic.up(&access).await?;
    println!("endpoint {endpoint:?}");
    let (url, raw) = ironic.publish_raw(image.as_ref(), sha, "image.raw").await?;
    println!("image {url} sha256:{raw}");

    let bmc = Bmc {
        address: bmc_addr.clone(),
        protocol: BmcProtocol::Redfish,
        username: "admin".into(),
        password: SecretRef::File(pw_file.into()),
        insecure: false,
        ca_file: None,
    };
    let cfg = kiti_ironic::driver_config(&bmc, &bmc.password.resolve(std::path::Path::new("/"))?)?;
    let c = IronicClient::new(&endpoint)?;
    let name = "bm-1";
    if c.node(name).await?.is_none() {
        let node = c
            .create_node(&json!({
                "name": name,
                "driver": cfg.driver,
                "boot_interface": cfg.boot_interface,
                "deploy_interface": "direct",
                "driver_info": cfg.driver_info,
                "properties": { "cpu_arch": "x86_64" },
            }))
            .await?;
        c.create_port(&node.uuid, mac).await?;
    }
    c.provision(name, "manage", None).await?;
    c.wait_provision(name, "manageable", Duration::from_mins(5))
        .await?;
    c.provision(name, "provide", None).await?;
    c.wait_provision(name, "available", Duration::from_mins(5))
        .await?;
    c.patch_node(
        name,
        &json!([{ "op": "add", "path": "/instance_info", "value": {
            "image_source": url.as_str(),
            "image_os_hash_algo": "sha256",
            "image_os_hash_value": raw,
            "image_disk_format": "raw",
        }}]),
    )
    .await?;
    c.provision(
        name,
        "active",
        Some(json!({ "configdrive": {
            "meta_data": { "hostname": name, "uuid": "lab" },
            "user_data": "#cloud-config\n{}",
        }})),
    )
    .await?;
    let node = c
        .wait_provision(name, "active", Duration::from_mins(30))
        .await?;
    println!("active: {node:?}");
    if a.iter().any(|x| x == "--cleanup") {
        tokio::time::sleep(Duration::from_mins(1)).await;
        c.provision(name, "deleted", None).await?;
        c.wait_provision(name, "available", Duration::from_mins(10))
            .await?;
        c.delete_node(name).await?;
        ironic.down().await?;
        println!("cleaned up");
    }
    Ok(())
}

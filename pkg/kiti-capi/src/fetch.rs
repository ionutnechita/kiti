// SPDX-License-Identifier: Apache-2.0
//! Download only (`cluster build --download-only`): every file a CAPI build
//! downloads goes into the workspace cache and every image it runs into
//! the Day-0 registry, so that a later build needs no internet.

use std::collections::BTreeSet;

use kiti_artifact::{Cache, Digest, Downloader};
use kiti_day0::{MirroredImage, RegistryAccess};
use kiti_nodes::Arch;
use serde::Serialize;
use url::Url;

use crate::providers::{self, BmoConfig, PROVIDERS};
use crate::{Capi, CapiError};

/// One file of a [`FetchPlan`], cached by digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedFile {
    /// What it is (`cluster-api`, `os-image`, `ipa-kernel`, …).
    pub what: String,
    pub url: Url,
    pub digest: String,
}

/// What [`Capi::fetch`] downloads, before the provider manifests are read
/// (they add the images of their controllers).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchPlan {
    pub files: Vec<PlannedFile>,
    /// Images known without reading a manifest: RKE2 and its CNI, kube-vip,
    /// Ironic and the management cluster's KIND node image.
    pub images: BTreeSet<String>,
}

/// Where BMO would reach Ironic: only for reading images out of the
/// manifests, never applied.
fn placeholder_bmo() -> BmoConfig {
    let u = |p: &str| -> Url {
        format!("https://ironic.invalid/{p}")
            .parse()
            .expect("static URL")
    };
    BmoConfig {
        api: u(""),
        deploy_kernel: u("kernel"),
        deploy_ramdisk: u("ramdisk"),
    }
}

impl Capi {
    /// The files and images of this kit's build (pure).
    pub fn fetch_plan(&self) -> Result<FetchPlan, CapiError> {
        let mut files: Vec<PlannedFile> = PROVIDERS
            .iter()
            .map(|p| PlannedFile {
                what: p.name.to_owned(),
                url: p.url.parse().expect("static URL"),
                digest: format!("sha256:{}", p.sha256),
            })
            .collect();
        for (url, sha, name) in kiti_ironic::ipa_files() {
            files.push(PlannedFile {
                what: name.to_owned(),
                url: url.parse().expect("static URL"),
                digest: format!("sha256:{sha}"),
            });
        }
        let m3 = self.metal3();
        files.push(PlannedFile {
            what: "os-image".into(),
            url: m3.image.url.clone(),
            digest: m3.image.checksum.parse::<Digest>()?.to_string(),
        });
        files.push(PlannedFile {
            what: "rke2-tarball".into(),
            url: self.release.tarball_url(Arch::Amd64),
            digest: self.release.tarball_digest(Arch::Amd64)?.to_string(),
        });
        files.push(PlannedFile {
            what: "rke2-install.sh".into(),
            url: providers::INSTALL_SH.0.parse().expect("static URL"),
            digest: format!("sha256:{}", providers::INSTALL_SH.1),
        });
        let mut images = self.release.images(self.spec.cni);
        images.insert(providers::KUBE_VIP_IMAGE.to_owned());
        images.insert(self.reader_image());
        images.insert(kiti_ironic::IRONIC_IMAGE.to_owned());
        if self.spec.management.is_none() {
            images.insert(kiti_kind::node_image(None)?.to_owned());
        }
        Ok(FetchPlan { files, images })
    }

    /// Download every file of [`Self::fetch_plan`] into the workspace
    /// cache (verified by digest; cached files are not downloaded again),
    /// then mirror its images and those of the provider controllers, and
    /// the management cluster's `kind` binary and node image.
    pub async fn fetch(&self, access: &RegistryAccess) -> Result<Vec<MirroredImage>, CapiError> {
        let plan = self.fetch_plan()?;
        let downloader = Downloader::new(access.downloader_options())?;
        let cache = Cache::new(self.ws.cache_dir());
        for f in &plan.files {
            tracing::info!(what = %f.what, url = %f.url, "fetching");
            cache
                .get_or_fetch(&downloader, &f.url, &f.digest.parse()?)
                .await?;
        }
        let bmo = placeholder_bmo();
        let mut images = plan.images;
        images.remove(kiti_kind::node_image(None)?);
        for p in PROVIDERS {
            let text = p.fetch(&self.ws, &access.downloader_options()).await?;
            images.extend(providers::images(&providers::prepare(p, &text, &bmo)?));
        }
        tracing::info!(count = images.len(), "mirroring Cluster API images");
        let client = kiti_day0::oci_client(access)?;
        let mut mirrored = kiti_day0::mirror_images(&client, access, &images).await?;
        // The local management cluster: `kind` and its node image.
        if self.spec.management.is_none() {
            mirrored.extend(self.mgmt()?.fetch(access).await?);
        }
        Ok(mirrored)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kit() -> kiti_config::LoadedKit {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../data/kits/capi-metal3.yaml");
        kiti_config::Loader::new().load(&path).unwrap()
    }

    #[test]
    fn plan_covers_every_download_of_a_build() {
        let capi = Capi::for_kit(&kit()).unwrap();
        let plan = capi.fetch_plan().unwrap();
        let what: Vec<&str> = plan.files.iter().map(|f| f.what.as_str()).collect();
        for p in PROVIDERS {
            assert!(what.contains(&p.name), "{}", p.name);
        }
        for w in [
            "ironic-python-agent.kernel",
            "ironic-python-agent.initramfs",
            "os-image",
            "rke2-tarball",
            "rke2-install.sh",
        ] {
            assert!(what.contains(&w), "{w}");
        }
        assert_eq!(what.len(), PROVIDERS.len() + 5);
        let os = plan.files.iter().find(|f| f.what == "os-image").unwrap();
        assert_eq!(
            os.digest,
            "sha256:ce8aacfc51dca2628edf87901336f21d0443bb9961d8523e727f33d76c2c77e2"
        );
        let tar = plan
            .files
            .iter()
            .find(|f| f.what == "rke2-tarball")
            .unwrap();
        assert!(
            tar.url.as_str().contains("v1.35.12%2Brke2r1"),
            "{}",
            tar.url
        );
        assert!(tar.url.as_str().ends_with("linux-amd64.tar.gz"));
        for f in &plan.files {
            assert_eq!(f.url.scheme(), "https", "{}", f.url);
            assert!(f.digest.parse::<Digest>().is_ok(), "{}", f.digest);
        }
        // The RKE2 release's images (the canal CNI included), and the
        // digest-pinned images kiti runs itself.
        let rke2 = capi.release.images(capi.spec.cni);
        assert!(rke2.is_subset(&plan.images));
        assert!(rke2.iter().any(|i| i.contains("flannel")), "canal");
        let reader = capi.reader_image();
        let own = [
            kiti_ironic::IRONIC_IMAGE,
            providers::KUBE_VIP_IMAGE,
            kiti_kind::node_image(None).unwrap(),
            reader.as_str(),
        ];
        for i in own {
            assert!(plan.images.contains(i) && i.contains("@sha256:"), "{i}");
        }
        assert_eq!(plan.images.len(), rke2.len() + own.len());
    }

    #[test]
    fn external_management_needs_no_kind() {
        let mut loaded = kit();
        let kiti_api::v1alpha1::Cluster::Capi(c) = &mut loaded.kit.spec.cluster else {
            unreachable!()
        };
        c.management = Some(
            serde_json::from_value(serde_json::json!({
                "kubeconfig": {"file": "/etc/kiti/mgmt.yaml"}, "context": "mgmt",
            }))
            .unwrap(),
        );
        let plan = Capi::for_kit(&loaded).unwrap().fetch_plan().unwrap();
        assert!(!plan.images.contains(kiti_kind::node_image(None).unwrap()));
        assert!(plan.images.contains(kiti_ironic::IRONIC_IMAGE));
    }
}

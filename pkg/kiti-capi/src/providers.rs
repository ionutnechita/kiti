// SPDX-License-Identifier: Apache-2.0
//! The management cluster's providers, installed without clusterctl: pinned
//! release manifests (verified by sha256), clusterctl variables substituted,
//! every image pinned by digest, server-side applied.
//!
//! Versions follow the release line of the RKE2 provider: CAPRKE2 v0.27 is
//! built against Cluster API v1.14, so core, Metal3 (CAPM3, IPAM, BMO) and
//! cert-manager are the matching current releases.

use std::collections::{BTreeMap, BTreeSet};

use kiti_artifact::{Cache, Digest, Downloader, DownloaderOptions};
use kiti_core::Workspace;
use serde_json::{Value, json};
use url::Url;

use crate::CapiError;

/// One provider's release manifest.
#[derive(Debug)]
pub struct Provider {
    pub name: &'static str,
    pub version: &'static str,
    pub(crate) url: &'static str,
    pub(crate) sha256: &'static str,
}

/// Every provider, in install order. cert-manager comes first: the others
/// need its webhook for their serving certificates.
pub const PROVIDERS: &[Provider] = &[
    Provider {
        name: "cert-manager",
        version: "v1.22.0",
        url: "https://github.com/cert-manager/cert-manager/releases/download/v1.22.0/cert-manager.yaml",
        sha256: "31988d40b809e2a07393c3fbcb954601bc262fb50e2c6bfb394f8acf57a348fd",
    },
    Provider {
        name: "cluster-api",
        version: "v1.14.5",
        url: "https://github.com/kubernetes-sigs/cluster-api/releases/download/v1.14.5/core-components.yaml",
        sha256: "e900439674f531a84823075d302f9ba75c895a1ed9f9a370068d9a6ac77ca69d",
    },
    Provider {
        name: "bootstrap-rke2",
        version: "v0.27.4",
        url: "https://github.com/rancher/cluster-api-provider-rke2/releases/download/v0.27.4/bootstrap-components.yaml",
        sha256: "813ab545174c8340afb89ee4dc99a89494771f57c2fca210bb03c95f13e7c6ae",
    },
    Provider {
        name: "control-plane-rke2",
        version: "v0.27.4",
        url: "https://github.com/rancher/cluster-api-provider-rke2/releases/download/v0.27.4/control-plane-components.yaml",
        sha256: "e9886366036adc66a4ddb84b0b40724e256769d42de445e7359ad0bc4607abf7",
    },
    Provider {
        name: "ipam-metal3",
        version: "v1.14.4",
        url: "https://github.com/metal3-io/ip-address-manager/releases/download/v1.14.4/ipam-components.yaml",
        sha256: "a24ba045bb461dd7c8da4b48c8fbcca8617b7b601f2902ea4fe7ad88733a61ca",
    },
    Provider {
        name: "infrastructure-metal3",
        version: "v1.14.4",
        url: "https://github.com/metal3-io/cluster-api-provider-metal3/releases/download/v1.14.4/infrastructure-components.yaml",
        sha256: "d24008ef38dfc66299c0203036ccdc4de6615510c626708b5b3f3a4679f40502",
    },
    Provider {
        name: BMO,
        version: "v0.14.4",
        url: "https://github.com/metal3-io/baremetal-operator/releases/download/v0.14.4/baremetal-operator.yaml",
        sha256: "1a4f632d8b8290b3f05efd1c14ea9972e3321a4b43a2ff5c9dec3ce5cc3c8836",
    },
];

/// The Bare Metal Operator, configured for kiti's Ironic.
pub(crate) const BMO: &str = "baremetal-operator";

/// Digests of the images the manifests reference by tag (index digests,
/// from the registries).
const IMAGE_DIGESTS: &[(&str, &str)] = &[
    (
        "quay.io/jetstack/cert-manager-controller:v1.22.0",
        "sha256:cf1702d844d598bb53e8a4dd4effe4f841b3794859283f82fb8f450dd0e46802",
    ),
    (
        "quay.io/jetstack/cert-manager-cainjector:v1.22.0",
        "sha256:bdadc8b553f396f148ad62586b573f8faf47a1e4fc4891114374e1ac387aa7ca",
    ),
    (
        "quay.io/jetstack/cert-manager-webhook:v1.22.0",
        "sha256:22153db422d5069ee492b77d62891e4b8b9ab9dd11f18eaee0ff24d4af89ee5b",
    ),
    (
        "registry.k8s.io/cluster-api/cluster-api-controller:v1.14.5",
        "sha256:8a95ddb08cd818090bd59f7671b3301c924c77ca241176d994990104a91d890f",
    ),
    (
        "ghcr.io/rancher/cluster-api-provider-rke2-bootstrap:v0.27.4",
        "sha256:2d3e972dfa253f48a759c40d2fc5e6597c8d7d1ace77c40f73995cc5f1299dd9",
    ),
    (
        "ghcr.io/rancher/cluster-api-provider-rke2-controlplane:v0.27.4",
        "sha256:394615b689481220389b5068d8ccc86bca0106a09dfe655be3ad7bc5d0e8c66d",
    ),
    (
        "quay.io/metal3-io/baremetal-operator:v0.14.4",
        "sha256:68292e7eec36e180ea71d0199a9d8258f978d648f07ae5843f8068f995b0f421",
    ),
];

/// kube-vip, run as a static pod on control-plane nodes for the API VIP.
pub const KUBE_VIP_IMAGE: &str = "ghcr.io/kube-vip/kube-vip:v1.3.3@sha256:6ffacb684a7931640c402e41c027e3a45ec687df648eb3ade28943893248312f";

/// RKE2's `install.sh` (from the tag of the newest pinned release); in
/// air-gapped mode it only installs the local tarball, so one script serves
/// every release.
pub(crate) const INSTALL_SH: (&str, &str) = (
    "https://raw.githubusercontent.com/rancher/rke2/v1.35.12%2Brke2r1/install.sh",
    "2d24db2184dd6b1a5e281fa45cc9a8234c889394721746f89b5fe953fdaaf40a",
);

/// Where BMO reads the Ironic CA and basic-auth credentials.
const BMO_CA_DIR: &str = "/opt/metal3/certs/ca";
const BMO_AUTH_DIR: &str = "/opt/metal3/auth/ironic";
pub(crate) const BMO_CA_SECRET: &str = "kiti-ironic-ca";
pub(crate) const BMO_AUTH_SECRET: &str = "kiti-ironic-credentials";

/// How BMO reaches Ironic.
#[derive(Debug, Clone)]
pub(crate) struct BmoConfig {
    /// Ironic API base (`https://<addr>:6385/`).
    pub api: Url,
    pub deploy_kernel: Url,
    pub deploy_ramdisk: Url,
}

impl Provider {
    fn digest(&self) -> Digest {
        format!("sha256:{}", self.sha256)
            .parse()
            .expect("pinned digest")
    }

    /// The verified manifest from the workspace cache, downloaded on first use.
    pub(crate) async fn fetch(
        &self,
        ws: &Workspace,
        download: &DownloaderOptions,
    ) -> Result<String, CapiError> {
        let url: Url = self.url.parse().expect("static URL");
        let downloader = Downloader::new(download.clone())?;
        let path = Cache::new(ws.cache_dir())
            .get_or_fetch(&downloader, &url, &self.digest())
            .await?;
        tokio::fs::read_to_string(&path)
            .await
            .map_err(|source| CapiError::Io { path, source })
    }
}

/// The verified `install.sh` in the workspace cache.
pub(crate) async fn install_sh(
    ws: &Workspace,
    download: &DownloaderOptions,
) -> Result<std::path::PathBuf, CapiError> {
    let url: Url = INSTALL_SH.0.parse().expect("static URL");
    let digest: Digest = format!("sha256:{}", INSTALL_SH.1)
        .parse()
        .expect("pinned digest");
    let downloader = Downloader::new(download.clone())?;
    Ok(Cache::new(ws.cache_dir())
        .get_or_fetch(&downloader, &url, &digest)
        .await?)
}

/// The objects of one provider's manifest: variables substituted (only
/// defaults; kiti sets none), images pinned, BMO configured for `bmo`.
pub(crate) fn prepare(p: &Provider, text: &str, bmo: &BmoConfig) -> Result<Vec<Value>, CapiError> {
    let text =
        crate::subst::substitute(text, &BTreeMap::new()).map_err(|names| CapiError::Variables {
            provider: p.name,
            names: names.into_iter().collect::<Vec<_>>().join(", "),
        })?;
    let manifest = |reason: String| CapiError::Manifest {
        provider: p.name,
        reason,
    };
    let mut objects = Vec::new();
    for obj in kiti_kube::parse_manifests(&text, p.name).map_err(|e| manifest(e.to_string()))? {
        let mut v = serde_json::to_value(&obj).map_err(|e| manifest(e.to_string()))?;
        pin_images(p.name, &mut v)?;
        // The aggregation controller owns the rules of aggregated roles;
        // applying the manifest's empty list would reset them every time.
        if v["kind"] == "ClusterRole"
            && v.get("aggregationRule").is_some()
            && let Some(o) = v.as_object_mut()
        {
            o.remove("rules");
        }
        objects.push(v);
    }
    if p.name == BMO {
        configure_bmo(&mut objects, bmo).map_err(manifest)?;
    }
    Ok(objects)
}

/// Rewrite every container image of pod templates to `<ref>@<digest>`.
fn pin_images(provider: &'static str, obj: &mut Value) -> Result<(), CapiError> {
    let Some(pod) = obj.pointer_mut("/spec/template/spec") else {
        return Ok(());
    };
    for list in ["containers", "initContainers"] {
        let Some(containers) = pod.get_mut(list).and_then(Value::as_array_mut) else {
            continue;
        };
        for c in containers {
            let Some(image) = c.get("image").and_then(Value::as_str) else {
                continue;
            };
            if image.contains("@sha256:") {
                continue;
            }
            let digest = IMAGE_DIGESTS
                .iter()
                .find(|(i, _)| *i == image)
                .map(|(_, d)| *d)
                .ok_or_else(|| CapiError::UnpinnedImage {
                    provider,
                    image: image.to_owned(),
                })?;
            c["image"] = json!(format!("{image}@{digest}"));
        }
    }
    Ok(())
}

/// Images of every pod template in `objects`.
pub(crate) fn images(objects: &[Value]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for o in objects {
        let Some(pod) = o.pointer("/spec/template/spec") else {
            continue;
        };
        for list in ["containers", "initContainers"] {
            for c in pod
                .get(list)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(i) = c.get("image").and_then(Value::as_str) {
                    out.insert(i.to_owned());
                }
            }
        }
    }
    out
}

/// Deployments of `objects`, to wait for.
pub(crate) fn deployments(objects: &[Value]) -> Vec<kiti_kube::ObjectRef> {
    objects
        .iter()
        .filter(|o| o["kind"] == "Deployment")
        .map(|o| {
            kiti_kube::ObjectRef::new(
                o["apiVersion"].as_str().unwrap_or_default(),
                "Deployment",
                o.pointer("/metadata/namespace").and_then(Value::as_str),
                o.pointer("/metadata/name")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            )
        })
        .collect()
}

/// Point BMO at kiti's Ironic: replace the sample values of the `ironic`
/// `ConfigMap`, mount the CA and basic-auth Secrets where BMO reads them.
fn configure_bmo(objects: &mut [Value], cfg: &BmoConfig) -> Result<(), String> {
    let cm = objects
        .iter_mut()
        .find(|o| o["kind"] == "ConfigMap" && o.pointer("/metadata/name") == Some(&json!("ironic")))
        .ok_or("no ConfigMap `ironic`")?;
    let endpoint = cfg.api.join("v1/").map_err(|e| e.to_string())?;
    cm["data"] = json!({
        "IRONIC_ENDPOINT": endpoint.as_str(),
        "DEPLOY_KERNEL_URL": cfg.deploy_kernel.as_str(),
        "DEPLOY_RAMDISK_URL": cfg.deploy_ramdisk.as_str(),
        "IRONIC_CACERT_FILE": format!("{BMO_CA_DIR}/tls.crt"),
        "IRONIC_INSECURE": "false",
    });
    let deploy = objects
        .iter_mut()
        .find(|o| o["kind"] == "Deployment")
        .ok_or("no Deployment")?;
    let pod = deploy
        .pointer_mut("/spec/template/spec")
        .ok_or("Deployment without a pod template")?;
    let volumes = pod
        .as_object_mut()
        .ok_or("pod spec is not a mapping")?
        .entry("volumes")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or("volumes is not a list")?;
    volumes.retain(|v| v["name"] != "kiti-ironic-ca" && v["name"] != "kiti-ironic-auth");
    volumes.push(json!({"name": "kiti-ironic-ca", "secret": {"secretName": BMO_CA_SECRET}}));
    volumes.push(json!({"name": "kiti-ironic-auth", "secret": {"secretName": BMO_AUTH_SECRET}}));
    let manager = pod["containers"]
        .as_array_mut()
        .and_then(|cs| cs.iter_mut().find(|c| c["name"] == "manager"))
        .ok_or("no container `manager`")?;
    let mounts = manager
        .as_object_mut()
        .ok_or("container is not a mapping")?
        .entry("volumeMounts")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or("volumeMounts is not a list")?;
    mounts.push(json!({"name": "kiti-ironic-ca", "mountPath": BMO_CA_DIR, "readOnly": true}));
    mounts.push(json!({"name": "kiti-ironic-auth", "mountPath": BMO_AUTH_DIR, "readOnly": true}));
    Ok(())
}

/// The Secrets [`configure_bmo`] mounts, in BMO's namespace.
pub(crate) fn bmo_secrets(
    namespace: &str,
    username: &str,
    password: &str,
    ca_pem: &[u8],
) -> Vec<Value> {
    vec![
        json!({
            "apiVersion": "v1", "kind": "Secret",
            "metadata": {"name": BMO_CA_SECRET, "namespace": namespace},
            "stringData": {"tls.crt": String::from_utf8_lossy(ca_pem)},
        }),
        json!({
            "apiVersion": "v1", "kind": "Secret",
            "metadata": {"name": BMO_AUTH_SECRET, "namespace": namespace},
            "stringData": {"username": username, "password": password},
        }),
    ]
}

/// BMO's namespace in its manifest.
pub(crate) fn namespace_of(objects: &[Value]) -> Option<String> {
    objects
        .iter()
        .find(|o| o["kind"] == "Namespace")
        .and_then(|o| o.pointer("/metadata/name"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BMO_SAMPLE: &str = r"
apiVersion: v1
kind: Namespace
metadata: {name: baremetal-operator-system}
---
apiVersion: v1
kind: ConfigMap
metadata: {name: ironic, namespace: baremetal-operator-system}
data:
  IRONIC_ENDPOINT: http://172.22.0.2:6385/v1/
  DHCP_RANGE: 172.22.0.10,172.22.0.100
---
apiVersion: apps/v1
kind: Deployment
metadata: {name: baremetal-operator-controller-manager, namespace: baremetal-operator-system}
spec:
  template:
    spec:
      containers:
        - name: manager
          image: quay.io/metal3-io/baremetal-operator:v0.14.4
          volumeMounts: [{name: cert, mountPath: /tmp/k8s-webhook-server/serving-certs}]
      volumes: [{name: cert, secret: {secretName: bmo-webhook-server-cert}}]
";

    fn cfg() -> BmoConfig {
        BmoConfig {
            api: "https://10.0.0.1:6385/".parse().unwrap(),
            deploy_kernel: "https://10.0.0.1:6180/ipa.kernel".parse().unwrap(),
            deploy_ramdisk: "https://10.0.0.1:6180/ipa.initramfs".parse().unwrap(),
        }
    }

    fn provider(name: &'static str) -> &'static Provider {
        PROVIDERS.iter().find(|p| p.name == name).unwrap()
    }

    #[test]
    fn table_is_complete() {
        assert_eq!(PROVIDERS[0].name, "cert-manager");
        for p in PROVIDERS {
            assert_eq!(p.sha256.len(), 64, "{}", p.name);
            assert!(p.url.contains(p.version), "{}", p.name);
            p.digest();
        }
        for (image, digest) in IMAGE_DIGESTS {
            assert!(image.contains(':') && !image.contains('@'), "{image}");
            assert!(
                digest.starts_with("sha256:") && digest.len() == 71,
                "{image}"
            );
        }
        assert!(KUBE_VIP_IMAGE.contains("@sha256:"));
    }

    #[test]
    fn bmo_points_at_ironic_and_mounts_secrets() {
        let objs = prepare(provider(BMO), BMO_SAMPLE, &cfg()).unwrap();
        assert_eq!(namespace_of(&objs).unwrap(), "baremetal-operator-system");
        let cm = &objs[1];
        assert_eq!(cm["data"]["IRONIC_ENDPOINT"], "https://10.0.0.1:6385/v1/");
        assert_eq!(
            cm["data"]["DEPLOY_RAMDISK_URL"],
            "https://10.0.0.1:6180/ipa.initramfs"
        );
        assert!(cm["data"].get("DHCP_RANGE").is_none());
        let pod = &objs[2]["spec"]["template"]["spec"];
        let c = &pod["containers"][0];
        assert_eq!(
            c["image"],
            "quay.io/metal3-io/baremetal-operator:v0.14.4@sha256:68292e7eec36e180ea71d0199a9d8258f978d648f07ae5843f8068f995b0f421"
        );
        let mounts: Vec<_> = c["volumeMounts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["mountPath"].as_str().unwrap())
            .collect();
        assert_eq!(
            mounts,
            [
                "/tmp/k8s-webhook-server/serving-certs",
                BMO_CA_DIR,
                BMO_AUTH_DIR
            ]
        );
        assert_eq!(pod["volumes"].as_array().unwrap().len(), 3);
        assert_eq!(
            images(&objs).into_iter().collect::<Vec<_>>(),
            [c["image"].as_str().unwrap()]
        );
        assert_eq!(deployments(&objs).len(), 1);

        let secrets = bmo_secrets("ns", "u", "p", b"PEM");
        assert_eq!(secrets[0]["stringData"]["tls.crt"], "PEM");
        assert_eq!(secrets[1]["metadata"]["name"], BMO_AUTH_SECRET);
    }

    #[test]
    fn aggregated_roles_leave_rules_alone() {
        let text = "apiVersion: rbac.authorization.k8s.io/v1\nkind: ClusterRole\nmetadata: {name: agg}\naggregationRule: {clusterRoleSelectors: [{matchLabels: {a: b}}]}\nrules: []\n---\napiVersion: rbac.authorization.k8s.io/v1\nkind: ClusterRole\nmetadata: {name: plain}\nrules: []\n";
        let objs = prepare(provider("cluster-api"), text, &cfg()).unwrap();
        assert!(objs[0].get("rules").is_none());
        assert_eq!(objs[1]["rules"], json!([]));
    }

    #[test]
    fn variables_and_unpinned_images() {
        let text = "apiVersion: apps/v1\nkind: Deployment\nmetadata: {name: d, namespace: n}\nspec:\n  template:\n    spec:\n      containers:\n        - name: m\n          image: example.com/x:1\n          args: [\"--addr=${ADDR:=:8443}\"]\n";
        let err = prepare(provider("cluster-api"), text, &cfg()).unwrap_err();
        assert!(matches!(err, CapiError::UnpinnedImage { .. }), "{err}");
        let pinned = text.replace("x:1", "x:1@sha256:00");
        let objs = prepare(provider("cluster-api"), &pinned, &cfg()).unwrap();
        assert_eq!(
            objs[0]["spec"]["template"]["spec"]["containers"][0]["args"][0],
            "--addr=:8443"
        );
        let err = prepare(
            provider("cluster-api"),
            &pinned.replace(":=:8443", ""),
            &cfg(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("ADDR"), "{err}");
    }
}

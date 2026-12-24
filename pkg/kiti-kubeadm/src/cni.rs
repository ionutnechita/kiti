// SPDX-License-Identifier: Apache-2.0
//! The pod network: the pinned upstream flannel manifest, with the kit's
//! pod CIDR.

use std::collections::BTreeSet;

use kiti_kube::DynamicObject;

use crate::KubeadmError;

pub(crate) const FLANNEL_VERSION: &str = "v0.29.0";
/// sha256 of `kube-flannel.yml` of the release.
pub(crate) const FLANNEL_MANIFEST_SHA: &str =
    "7d26cd507c544cadf9efc2f13f48e9820bc2e593cdd0ea3149f3649c50799b5e";

pub(crate) fn flannel_url() -> String {
    format!(
        "https://github.com/flannel-io/flannel/releases/download/{FLANNEL_VERSION}/kube-flannel.yml"
    )
}

/// Parse the manifest and set `Network` of `net-conf.json` to `pod_cidr`.
pub(crate) fn flannel_objects(
    manifest: &str,
    pod_cidr: &str,
) -> Result<Vec<DynamicObject>, KubeadmError> {
    let mut objects = kiti_kube::parse_manifests(manifest, "kube-flannel.yml")?;
    let mut patched = false;
    for o in &mut objects {
        let is_cfg = o.types.as_ref().is_some_and(|t| t.kind == "ConfigMap")
            && o.metadata.name.as_deref() == Some("kube-flannel-cfg");
        if !is_cfg {
            continue;
        }
        let bad = || KubeadmError::Render("flannel ConfigMap without net-conf.json".into());
        let text = o.data["data"]["net-conf.json"].as_str().ok_or_else(bad)?;
        let mut conf: serde_json::Value =
            serde_json::from_str(text).map_err(|e| KubeadmError::Render(e.to_string()))?;
        conf["Network"] = pod_cidr.into();
        o.data["data"]["net-conf.json"] = serde_json::to_string_pretty(&conf)
            .map_err(|e| KubeadmError::Render(e.to_string()))?
            .into();
        patched = true;
    }
    if !patched {
        return Err(KubeadmError::Render(
            "flannel manifest has no kube-flannel-cfg ConfigMap".into(),
        ));
    }
    Ok(objects)
}

/// Container images the objects use.
pub(crate) fn images(objects: &[DynamicObject]) -> BTreeSet<String> {
    fn walk(v: &serde_json::Value, out: &mut BTreeSet<String>) {
        match v {
            serde_json::Value::Object(m) => {
                for (k, v) in m {
                    if k == "image"
                        && let Some(s) = v.as_str()
                    {
                        out.insert(s.to_owned());
                    } else {
                        walk(v, out);
                    }
                }
            }
            serde_json::Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    for o in objects {
        walk(&o.data, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: &str = r#"apiVersion: v1
kind: Namespace
metadata:
  name: kube-flannel
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: kube-flannel-cfg
  namespace: kube-flannel
data:
  net-conf.json: |
    {
      "Network": "10.244.0.0/16",
      "Backend": {"Type": "vxlan"}
    }
---
apiVersion: apps/v1
kind: DaemonSet
metadata:
  name: kube-flannel-ds
  namespace: kube-flannel
spec:
  template:
    spec:
      initContainers:
      - name: install-cni-plugin
        image: ghcr.io/flannel-io/flannel-cni-plugin:v1.10.0-flannel1
      containers:
      - name: kube-flannel
        image: ghcr.io/flannel-io/flannel:v0.29.0
"#;

    #[test]
    fn patches_pod_cidr_and_lists_images() {
        let objs = flannel_objects(M, "10.42.0.0/16").unwrap();
        let conf: serde_json::Value =
            serde_json::from_str(objs[1].data["data"]["net-conf.json"].as_str().unwrap()).unwrap();
        assert_eq!(conf["Network"], "10.42.0.0/16");
        assert_eq!(conf["Backend"]["Type"], "vxlan");
        let imgs: Vec<_> = images(&objs).into_iter().collect();
        assert_eq!(
            imgs,
            [
                "ghcr.io/flannel-io/flannel-cni-plugin:v1.10.0-flannel1",
                "ghcr.io/flannel-io/flannel:v0.29.0"
            ]
        );
    }

    #[test]
    fn rejects_manifest_without_config() {
        assert!(
            flannel_objects(
                "apiVersion: v1\nkind: Namespace\nmetadata: {name: x}\n",
                "10.42.0.0/16"
            )
            .is_err()
        );
    }
}

// SPDX-License-Identifier: Apache-2.0
//! Pinned releases: Kubernetes binaries, the container runtime, CNI
//! plugins and the control-plane images of every supported version.
//!
//! Digests come from the official release checksums (`dl.k8s.io/…/<bin>.sha256`,
//! the GitHub release `.sha256sum` / `.sha256` assets).

use std::collections::BTreeSet;

use kiti_nodes::Arch;

use crate::KubeadmError;

/// One supported Kubernetes release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Release {
    pub version: &'static str,
    /// sha256 of kubeadm, kubelet, kubectl: `[amd64, arm64]`.
    kubeadm: [&'static str; 2],
    kubelet: [&'static str; 2],
    kubectl: [&'static str; 2],
    pub coredns: &'static str,
    pub pause: &'static str,
    pub etcd: &'static str,
    crictl: &'static str,
    crictl_sha: [&'static str; 2],
}

/// Supported releases, newest first; the first is the default.
pub(crate) const RELEASES: &[Release] = &[
    Release {
        version: "v1.35.12",
        kubeadm: [
            "48d419b85369608161a12a5fdc1a2fc5715613541d9accbd85ebd085d08e6de6",
            "a52be528005a0b24a62b3365d8b2d1ea0fe05da4a8f7b8be278225f3b666e8e3",
        ],
        kubelet: [
            "12396540bdb075e6eabc2fcbe0453ea3966381c10407cdcea39c232a7614231b",
            "654d02858f9b9eb389085f98cb74cbd7ff47736fbe7c5206bbeab165bca6a3c9",
        ],
        kubectl: [
            "8f92535a14b567adbda5b48f8192105ad42f53027d9b5f9edb869451809917e6",
            "5b00a68918f73c03b370264504ba5d378b39493d3267130b69f29cab0e019569",
        ],
        coredns: "v1.13.1",
        pause: "3.10.1",
        etcd: "3.6.6-0",
        crictl: "v1.35.0",
        crictl_sha: [
            "2e141e5b22cb189c40365a11807d69b76b9b3caced89fac2f4ec879408ce2177",
            "519071de89b64c43e2a1661bb5489c6c3fd5e9e5fcef75e50e542b0c891f1118",
        ],
    },
    Release {
        version: "v1.34.13",
        kubeadm: [
            "9978fcd64b7b32b9b5b870fc95dc2f86ea2f376d8f2a1d0541dc27304d49550d",
            "11917ba57993306dc9b13d858c5f92775bf8d95fe879372608f88500e342b31f",
        ],
        kubelet: [
            "eb5f718b6cd848ff14e6be89933ef96856f12e3b64a68504b49748afbfe7c0c0",
            "170c87e456b4e987ebbfd13fc75b28317a7cb4f5dedb10de48c2ffb4cb9b2f11",
        ],
        kubectl: [
            "b4bb494e9466a7a94bb851414548bc0d3e2f8da90757e6eccc3371e648648591",
            "66e8283d52d9bc1f9c0e9daade7c971cd20db5a379306862897dfb25395f3e03",
        ],
        coredns: "v1.12.1",
        pause: "3.10.1",
        etcd: "3.6.5-0",
        crictl: "v1.34.0",
        crictl_sha: [
            "a8ff2a3edb37a98daf3aba7c3b284fe0aa5bff24166d896ab9ef64c8913c9f51",
            "c31d252e203df5f4cf37f314bd3092eb79087e791631c1e607087c74b6d0423f",
        ],
    },
];

pub(crate) const CONTAINERD_VERSION: &str = "v2.4.4";
const CONTAINERD_SHA: [&str; 2] = [
    "303459653ef8ca12ed05e636a7c0e320e5b801d71db10f66cb65e01add55c39b",
    "e103a31bb430f621cab5491fae107446de4692ca4e4324e12f316a6169c63ed1",
];
/// `containerd.service` of the same tag.
const CONTAINERD_UNIT_SHA: &str =
    "1941362cbaa89dd591b99c32b050d82c583d3cd2e5fa63085d7017457ec5fca8";
pub(crate) const RUNC_VERSION: &str = "v1.6.1";
const RUNC_SHA: [&str; 2] = [
    "6365b6142b042ad76e8bee7e9d2e55713f6ff67e7a764590257fc70b1a63fac8",
    "ee5749fa3e7478e8579c4c74db8d83f1a3636ce89f9527a83b573b468ab6eca5",
];
pub(crate) const CNI_PLUGINS_VERSION: &str = "v1.10.0";
const CNI_PLUGINS_SHA: [&str; 2] = [
    "ce8603d6a1bd448efba5bd6dc44f38dce349f821aa57e1bb354b52628ebf1853",
    "4f25d7f136be368746185fba6557d799cf3e1890f7556d450744ea20d300d68c",
];

/// How a downloaded artifact is installed on a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Install {
    /// A single file, placed at the path.
    File(&'static str),
    /// A tarball: every regular file under `prefix` of the archive goes
    /// into the directory.
    Tar {
        prefix: &'static str,
        dir: &'static str,
    },
}

/// One digest-pinned download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Artifact {
    pub name: &'static str,
    pub url: String,
    pub sha256: &'static str,
    pub install: Install,
    pub mode: u32,
}

fn idx(arch: Arch) -> usize {
    match arch {
        Arch::Amd64 => 0,
        Arch::Arm64 => 1,
    }
}

/// The release for `version` (`None`: the newest).
pub(crate) fn release(version: Option<&str>) -> Result<&'static Release, KubeadmError> {
    let Some(v) = version else {
        return Ok(&RELEASES[0]);
    };
    RELEASES
        .iter()
        .find(|r| r.version == v)
        .ok_or_else(|| KubeadmError::UnsupportedVersion {
            requested: v.to_owned(),
            supported: RELEASES
                .iter()
                .map(|r| r.version)
                .collect::<Vec<_>>()
                .join(", "),
        })
}

/// The Kubernetes version a kit asking for `version` gets (`None`: the
/// newest).
pub fn kubernetes_version(version: Option<&str>) -> Result<&'static str, KubeadmError> {
    Ok(release(version)?.version)
}

impl Release {
    /// The images `kubeadm config images list` prints for this version.
    pub(crate) fn images(&self) -> BTreeSet<String> {
        let v = self.version;
        [
            format!("registry.k8s.io/kube-apiserver:{v}"),
            format!("registry.k8s.io/kube-controller-manager:{v}"),
            format!("registry.k8s.io/kube-scheduler:{v}"),
            format!("registry.k8s.io/kube-proxy:{v}"),
            format!("registry.k8s.io/coredns/coredns:{}", self.coredns),
            self.pause_image(),
            format!("registry.k8s.io/etcd:{}", self.etcd),
        ]
        .into_iter()
        .collect()
    }

    pub(crate) fn pause_image(&self) -> String {
        format!("registry.k8s.io/pause:{}", self.pause)
    }

    /// Everything a node of `arch` needs.
    pub(crate) fn artifacts(&self, arch: Arch) -> Vec<Artifact> {
        let a = arch.as_str();
        let i = idx(arch);
        let v = self.version;
        let k8s = |name: &'static str, sha: [&'static str; 2]| Artifact {
            name,
            url: format!("https://dl.k8s.io/release/{v}/bin/linux/{a}/{name}"),
            sha256: sha[i],
            install: Install::File(match name {
                "kubeadm" => "/usr/local/bin/kubeadm",
                "kubelet" => "/usr/local/bin/kubelet",
                _ => "/usr/local/bin/kubectl",
            }),
            mode: 0o755,
        };
        let cv = CONTAINERD_VERSION.trim_start_matches('v');
        vec![
            k8s("kubeadm", self.kubeadm),
            k8s("kubelet", self.kubelet),
            k8s("kubectl", self.kubectl),
            Artifact {
                name: "containerd",
                url: format!(
                    "https://github.com/containerd/containerd/releases/download/{CONTAINERD_VERSION}/containerd-{cv}-linux-{a}.tar.gz"
                ),
                sha256: CONTAINERD_SHA[i],
                install: Install::Tar {
                    prefix: "bin/",
                    dir: "/usr/local/bin",
                },
                mode: 0o755,
            },
            Artifact {
                name: "containerd.service",
                url: format!(
                    "https://raw.githubusercontent.com/containerd/containerd/{CONTAINERD_VERSION}/containerd.service"
                ),
                sha256: CONTAINERD_UNIT_SHA,
                install: Install::File("/etc/systemd/system/containerd.service"),
                mode: 0o644,
            },
            Artifact {
                name: "runc",
                url: format!(
                    "https://github.com/opencontainers/runc/releases/download/{RUNC_VERSION}/runc.{a}"
                ),
                sha256: RUNC_SHA[i],
                install: Install::File("/usr/local/sbin/runc"),
                mode: 0o755,
            },
            Artifact {
                name: "cni-plugins",
                url: format!(
                    "https://github.com/containernetworking/plugins/releases/download/{CNI_PLUGINS_VERSION}/cni-plugins-linux-{a}-{CNI_PLUGINS_VERSION}.tgz"
                ),
                sha256: CNI_PLUGINS_SHA[i],
                install: Install::Tar {
                    prefix: "",
                    dir: "/opt/cni/bin",
                },
                mode: 0o755,
            },
            Artifact {
                name: "crictl",
                url: format!(
                    "https://github.com/kubernetes-sigs/cri-tools/releases/download/{c}/crictl-{c}-linux-{a}.tar.gz",
                    c = self.crictl
                ),
                sha256: self.crictl_sha[i],
                install: Install::Tar {
                    prefix: "",
                    dir: "/usr/local/bin",
                },
                mode: 0o755,
            },
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The release archives ship the default release's kubectl.
    #[test]
    fn release_workflow_bundles_the_default_kubectl() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../.github/workflows/release.yml"
        );
        let wf = std::fs::read_to_string(path).unwrap();
        let d = RELEASES[0];
        assert!(
            wf.contains(&format!("KUBECTL_VERSION: {}", d.version)),
            "bump release.yml"
        );
        for sha in d.kubectl {
            assert!(wf.contains(&format!("kubectl_sha256: {sha}")), "{sha}");
        }
    }

    #[test]
    fn version_selection() {
        assert_eq!(release(None).unwrap().version, RELEASES[0].version);
        assert_eq!(release(Some("v1.34.13")).unwrap().version, "v1.34.13");
        let e = release(Some("v1.30.0")).unwrap_err();
        assert!(e.to_string().contains("v1.30.0"), "{e}");
        let KubeadmError::UnsupportedVersion { supported, .. } = e else {
            panic!("{e:?}")
        };
        assert_eq!(supported, "v1.35.12, v1.34.13");
    }

    #[test]
    fn digests_are_sha256_hex() {
        for r in RELEASES {
            for arch in [Arch::Amd64, Arch::Arm64] {
                for a in r.artifacts(arch) {
                    assert_eq!(a.sha256.len(), 64, "{}", a.name);
                    assert!(a.sha256.bytes().all(|c| c.is_ascii_hexdigit()));
                    assert!(a.url.starts_with("https://"));
                }
            }
        }
    }

    #[test]
    fn images_match_kubeadm_config_images_list() {
        // `kubeadm config images list --kubernetes-version v1.34.13`
        let want = "registry.k8s.io/coredns/coredns:v1.12.1
registry.k8s.io/etcd:3.6.5-0
registry.k8s.io/kube-apiserver:v1.34.13
registry.k8s.io/kube-controller-manager:v1.34.13
registry.k8s.io/kube-proxy:v1.34.13
registry.k8s.io/kube-scheduler:v1.34.13
registry.k8s.io/pause:3.10.1";
        let got = release(Some("v1.34.13")).unwrap().images();
        assert_eq!(got.into_iter().collect::<Vec<_>>().join("\n"), want);
        let v135 = release(Some("v1.35.12")).unwrap().images();
        assert!(v135.contains("registry.k8s.io/etcd:3.6.6-0"));
        assert!(v135.contains("registry.k8s.io/coredns/coredns:v1.13.1"));
    }

    #[test]
    fn arch_selects_urls() {
        let r = release(None).unwrap();
        let arm = r.artifacts(Arch::Arm64);
        assert!(arm[0].url.ends_with("/linux/arm64/kubeadm"));
        assert!(arm.iter().any(|a| a.url.ends_with("/runc.arm64")));
        assert_eq!(arm[0].sha256, r.kubeadm[1]);
    }
}

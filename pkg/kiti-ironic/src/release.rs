// SPDX-License-Identifier: Apache-2.0
//! Pinned Ironic container image and deploy ramdisk.

/// Ironic release the services run (the `Metal3` build of `OpenStack` Ironic).
pub const IRONIC_VERSION: &str = "v40.0.0";

/// Pinned Ironic image (multi-arch index digest). It carries the API and
/// conductor, httpd, dnsmasq and the iPXE binaries; each service is one
/// of its entrypoints.
pub const IRONIC_IMAGE: &str = "quay.io/metal3-io/ironic:v40.0.0@sha256:6d9a104d3dbc5a3dcf2590252c84afdbcbd36a366018d00b00dfbaeb4f7e5f57";

/// Deploy ramdisk (`ironic-python-agent`) build: the `OpenStack` 2026.2
/// branch on `CentOS` Stream 9.
pub const IPA_BUILD: &str = "ipa-centos9-stable-2026.2";

/// Where the deploy ramdisk builds are published.
pub(crate) const IPA_BASE_URL: &str =
    "https://tarballs.opendev.org/openstack/ironic-python-agent/dib/files";

/// sha256 of the IPA kernel of [`IPA_BUILD`].
///
/// The branch files are rebuilt upstream from time to time; a rebuild
/// changes the digest and the download is refused until these pins are
/// updated (a cached copy keeps working).
pub const IPA_KERNEL_SHA256: &str =
    "7534f1776718c4b773173cdb126362270a856714f58cb816c6a13e4acc015270";
/// sha256 of the IPA initramfs of [`IPA_BUILD`].
pub const IPA_INITRAMFS_SHA256: &str =
    "2cb739979c97ed784eefa56689c87f4ce5d75c97e360fe63a3d10fa95823efd9";

/// (download URL, sha256, name served as) of the deploy kernel and ramdisk.
pub(crate) fn ipa_files() -> [(String, &'static str, &'static str); 2] {
    [
        (
            format!("{IPA_BASE_URL}/{IPA_BUILD}.kernel"),
            IPA_KERNEL_SHA256,
            "ironic-python-agent.kernel",
        ),
        (
            format!("{IPA_BASE_URL}/{IPA_BUILD}.initramfs"),
            IPA_INITRAMFS_SHA256,
            "ironic-python-agent.initramfs",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_are_digests() {
        let (_, digest) = IRONIC_IMAGE.split_once("@sha256:").unwrap();
        assert_eq!(digest.len(), 64);
        assert!(IRONIC_IMAGE.contains(&format!(":{IRONIC_VERSION}@")));
        for (url, sha, name) in ipa_files() {
            assert_eq!(sha.len(), 64, "{url}");
            assert!(sha.bytes().all(|b| b.is_ascii_hexdigit()));
            assert!(url.starts_with("https://") && url.contains(IPA_BUILD));
            // The plain-HTTP server only serves `ironic*` files from images/.
            assert!(name.starts_with("ironic-python-agent."));
        }
    }
}

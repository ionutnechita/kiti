// SPDX-License-Identifier: Apache-2.0
//! Copies against a real zot registry (TLS with a kiti CA, htpasswd auth)
//! and Docker Hub.
//!
//! Run with `KITI_TEST_OCI=1 cargo test -p kiti-oci --test real`; it needs
//! Docker and network access. Without the variable the test does nothing.

use std::path::{Path, PathBuf};
use std::process::Command;

use bytes::Bytes;
use kiti_artifact::{Algorithm, Digest};
use kiti_oci::manifest::{HELM_CHART_LAYER, HELM_CONFIG, OCI_MANIFEST};
use kiti_oci::{
    Client, ClientOptions, CopyOptions, Credentials, Manifest, ManifestKind, Mirror, Platforms,
    Reference, UploadMode,
};
use kiti_pki::{CaOptions, LeafOptions, Pki, Usage};
use secrecy::SecretString;

const ZOT: &str = "ghcr.io/project-zot/zot:v2.1.24";
const UPSTREAM: &str = "docker.io/library/busybox:1.37";

fn enabled() -> bool {
    let on = std::env::var("KITI_TEST_OCI").is_ok_and(|v| v == "1");
    if !on {
        eprintln!("skipped: set KITI_TEST_OCI=1 to run");
    }
    on
}

/// A throwaway zot container, removed on drop.
struct Zot {
    name: String,
    host: String,
    ca_pem: Vec<u8>,
    creds: Credentials,
    _dir: tempfile::TempDir,
}

impl Drop for Zot {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &self.name])
            .output();
    }
}

fn run(cmd: &mut Command) -> String {
    let out = cmd.output().expect("run command");
    assert!(
        out.status.success(),
        "{cmd:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn mkdir(p: &Path) -> PathBuf {
    std::fs::create_dir_all(p).unwrap();
    p.to_owned()
}

async fn start_zot(tag: &str) -> Zot {
    let dir = tempfile::tempdir().unwrap();
    let pki = Pki::open(dir.path().join("pki"));
    let ca = pki.ensure_ca(&CaOptions::default()).unwrap();
    let leaf = pki
        .ensure_leaf(
            &ca,
            "registry",
            &LeafOptions::new("registry", Usage::ServerAuth)
                .dns("localhost")
                .ip("127.0.0.1".parse().unwrap()),
        )
        .unwrap();
    let tls_dir = leaf.cert_path().parent().unwrap().to_owned();
    let config_dir = mkdir(&dir.path().join("config"));
    let data_dir = mkdir(&dir.path().join("data"));
    let creds = Credentials::new("kiti", SecretString::from("test-password-1".to_owned()));
    let reg_creds = kiti_registry::Credentials {
        username: creds.username.clone(),
        password: creds.password.clone(),
    };
    std::fs::write(
        config_dir.join("config.json"),
        kiti_registry::zot_config().to_string(),
    )
    .unwrap();
    std::fs::write(
        config_dir.join("htpasswd"),
        kiti_registry::htpasswd_line(&reg_creds).unwrap(),
    )
    .unwrap();

    let user = format!(
        "{}:{}",
        run(Command::new("id").arg("-u")),
        run(Command::new("id").arg("-g"))
    );
    let name = format!("kiti-oci-test-{tag}-{}", std::process::id());
    let vol = |src: &Path, dst: &str, mode: &str| format!("{}:{dst}:{mode}", src.display());
    run(Command::new("docker").args([
        "run",
        "-d",
        "--name",
        &name,
        "--user",
        &user,
        "-p",
        "127.0.0.1::5000",
        "-v",
        &vol(&config_dir, "/etc/zot", "ro,Z"),
        "-v",
        &vol(&tls_dir, "/etc/zot-tls", "ro,Z"),
        "-v",
        &vol(&data_dir, "/var/lib/registry", "Z"),
        ZOT,
        "serve",
        "/etc/zot/config.json",
    ]));
    // From here on the guard removes the container, whatever fails.
    let mut zot = Zot {
        name,
        host: String::new(),
        ca_pem: ca.cert_pem().as_bytes().to_vec(),
        creds,
        _dir: dir,
    };
    let port = run(Command::new("docker").args(["port", &zot.name, "5000/tcp"]));
    zot.host = port
        .lines()
        .next()
        .unwrap()
        .trim()
        .replace("0.0.0.0", "127.0.0.1");
    kiti_registry::probe(
        &format!("https://{}", zot.host),
        &zot.ca_pem,
        &reg_creds,
        &kiti_registry::ProbeOptions::default(),
    )
    .await
    .expect("zot ready");
    zot
}

fn client_for(zot: &Zot, upload: UploadMode) -> Client {
    let mut opts = ClientOptions {
        extra_ca_pem: Some(zot.ca_pem.clone()),
        no_proxy: vec![zot.host.clone()],
        upload,
        ..ClientOptions::default()
    };
    opts.credentials.insert(zot.host.clone(), zot.creds.clone());
    Client::new(opts).unwrap()
}

fn sha(b: &[u8]) -> Digest {
    Digest::compute(Algorithm::Sha256, b)
}

#[tokio::test]
async fn mirror_from_docker_hub_into_zot() {
    if !enabled() {
        return;
    }
    let zot = start_zot("mirror").await;
    let client = client_for(&zot, UploadMode::Monolithic);
    let mirror = Mirror::new(&zot.host).unwrap();
    let src = Reference::parse(UPSTREAM).unwrap();
    let dst = mirror.rewrite(&src).unwrap();
    assert_eq!(dst.repository(), "docker.io/library/busybox");

    // Upstream index and children.
    let upstream = client.get_manifest(&src).await.unwrap();
    let ManifestKind::Index(up_index) = upstream.parse().unwrap() else {
        panic!("busybox is expected to be multi-arch")
    };
    eprintln!(
        "upstream {} {} with {} manifests",
        upstream.media_type,
        upstream.digest,
        up_index.manifests.len()
    );

    // 1. All platforms: digests preserved.
    let t = std::time::Instant::now();
    let all = client
        .copy(&src, &dst, &CopyOptions::default())
        .await
        .unwrap();
    eprintln!("copy all: {all:#?} in {:?}", t.elapsed());
    assert_eq!(all.digest, upstream.digest);
    assert!(!all.filtered);
    assert!(all.blobs_copied > 0 && all.bytes_copied > 0);
    let mirrored = client.get_manifest(&dst).await.unwrap();
    assert_eq!(mirrored.digest, upstream.digest);
    assert_eq!(mirrored.bytes, upstream.bytes);
    for child in &up_index.manifests {
        let r = dst.clone().without_tag().with_digest(child.digest.clone());
        let got = client.get_manifest(&r).await.unwrap();
        assert_eq!(got.digest, child.digest);
        if let ManifestKind::Image(img) = got.parse().unwrap() {
            for b in img.blobs() {
                assert_eq!(
                    client.head_blob(&dst, &b.digest).await.unwrap(),
                    Some(b.size)
                );
            }
        }
    }

    // 2. Again: everything skipped.
    let again = client
        .copy(&src, &dst, &CopyOptions::default())
        .await
        .unwrap();
    eprintln!("copy again: {again:#?}");
    assert_eq!(again.digest, upstream.digest);
    assert_eq!(
        (
            again.manifests_copied,
            again.blobs_copied,
            again.bytes_copied
        ),
        (0, 0, 0)
    );
    assert!(again.manifests_skipped >= 1);

    // 3. A single platform, chunked uploads: filtered index.
    let chunked = client_for(
        &zot,
        UploadMode::Chunked {
            chunk_size: 512 * 1024,
        },
    );
    let single_dst = Reference::parse(&format!("{}/single/busybox:1.37", zot.host)).unwrap();
    let arm64 = CopyOptions {
        platforms: Platforms::List(vec!["linux/arm64".parse().unwrap()]),
        ..CopyOptions::default()
    };
    let one = chunked.copy(&src, &single_dst, &arm64).await.unwrap();
    eprintln!("copy linux/arm64: {one:#?}");
    assert!(one.filtered);
    assert_ne!(one.digest, upstream.digest);
    assert_eq!(one.source_digest, upstream.digest);
    assert!(one.blobs_copied > 0);
    let filtered = chunked.get_manifest(&single_dst).await.unwrap();
    assert_eq!(filtered.digest, one.digest);
    let ManifestKind::Index(fi) = filtered.parse().unwrap() else {
        panic!("filtered index expected")
    };
    let arm: Vec<_> = fi
        .manifests
        .iter()
        .filter(|d| {
            d.platform
                .as_ref()
                .is_some_and(|p| p.architecture == "arm64")
        })
        .collect();
    assert_eq!(arm.len(), 1);
    assert!(fi.manifests.iter().all(|d| {
        d.platform
            .as_ref()
            .is_some_and(|p| p.architecture == "arm64" || p.os == "unknown")
    }));
    let up_arm = up_index
        .manifests
        .iter()
        .find(|d| {
            d.platform
                .as_ref()
                .is_some_and(|p| p.architecture == "arm64")
        })
        .unwrap();
    assert_eq!(arm[0].digest, up_arm.digest, "child digests are preserved");
    let again = chunked.copy(&src, &single_dst, &arm64).await.unwrap();
    assert_eq!((again.manifests_copied, again.blobs_copied), (0, 0));

    // 4. Within the registry: blobs are mounted (or skipped), not re-sent.
    let local_src = dst.clone();
    let local_dst = Reference::parse(&format!("{}/copies/busybox:1.37", zot.host)).unwrap();
    let amd = CopyOptions {
        platforms: Platforms::List(vec!["linux/amd64".parse().unwrap()]),
        ..CopyOptions::default()
    };
    let local = client.copy(&local_src, &local_dst, &amd).await.unwrap();
    eprintln!("copy within zot: {local:#?}");
    assert_eq!(local.blobs_copied, 0, "same-registry blobs are mounted");
    assert!(local.blobs_mounted > 0);

    // Listings.
    let tags = client.list_tags(&dst).await.unwrap();
    assert!(tags.contains(&"1.37".to_owned()), "{tags:?}");
    let repos = client.catalog(&zot.host).await.unwrap();
    eprintln!("catalog: {repos:?}");
    assert!(repos.contains(&"docker.io/library/busybox".to_owned()));
    assert!(repos.contains(&"single/busybox".to_owned()));
}

#[tokio::test]
async fn helm_chart_artifact_roundtrip() {
    if !enabled() {
        return;
    }
    let zot = start_zot("helm").await;
    let client = client_for(&zot, UploadMode::Monolithic);
    let chart = Reference::parse(&format!("oci://{}/charts/demo:0.1.0", zot.host)).unwrap();

    // Push a minimal chart artifact by hand.
    let config = Bytes::from_static(br#"{"name":"demo","version":"0.1.0","apiVersion":"v2"}"#);
    let tgz = Bytes::from(vec![
        0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ]);
    let (cd, ld) = (sha(&config), sha(&tgz));
    client.push_blob(&chart, &cd, config.clone()).await.unwrap();
    client.push_blob(&chart, &ld, tgz.clone()).await.unwrap();
    let doc = serde_json::json!({
        "schemaVersion": 2,
        "mediaType": OCI_MANIFEST,
        "config": {"mediaType": HELM_CONFIG, "digest": cd.to_string(), "size": config.len()},
        "layers": [{"mediaType": HELM_CHART_LAYER, "digest": ld.to_string(), "size": tgz.len()}]
    });
    let m = Manifest::from_bytes(Bytes::from(serde_json::to_vec(&doc).unwrap()), None).unwrap();
    client.push_manifest(&chart, &m).await.unwrap();

    // Copy it like any image, then pull the chart archive.
    let copy_ref = Reference::parse(&format!("{}/mirror/charts/demo:0.1.0", zot.host)).unwrap();
    let report = client
        .copy(&chart, &copy_ref, &CopyOptions::default())
        .await
        .unwrap();
    assert_eq!(report.digest, m.digest);
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("demo-0.1.0.tgz");
    let layer = client.pull_helm_chart(&copy_ref, &dest).await.unwrap();
    assert_eq!(layer.digest, ld);
    assert_eq!(std::fs::read(&dest).unwrap(), tgz.to_vec());
}

// SPDX-License-Identifier: Apache-2.0
//! Mirroring many images: several at once, reported in order.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use kiti_artifact::{Algorithm, Digest};
use kiti_day0::{RegistryAccess, Upstream, mirror_images};
use kiti_oci::{Client, ClientOptions, OciError, ProxyConfig};
use wiremock::matchers::{any, method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// An index without images, so there is nothing more to look up.
const MANIFEST: &str =
    r#"{"schemaVersion":2,"mediaType":"application/vnd.oci.image.index.v1+json","manifests":[]}"#;
const DELAY: Duration = Duration::from_millis(300);

fn host(server: &MockServer) -> String {
    server.uri().trim_start_matches("http://").to_owned()
}

fn image() -> ResponseTemplate {
    let digest = Digest::compute(Algorithm::Sha256, MANIFEST.as_bytes());
    ResponseTemplate::new(200)
        .insert_header("docker-content-digest", digest.to_string().as_str())
        .set_body_raw(MANIFEST, "application/vnd.oci.image.index.v1+json")
}

async fn serve(server: &MockServer, answer: ResponseTemplate) {
    Mock::given(any())
        .respond_with(answer)
        .with_priority(9)
        .mount(server)
        .await;
}

fn setup(source: &MockServer, target: &MockServer) -> (Client, RegistryAccess) {
    let client = Client::new(ClientOptions {
        plain_http: vec![host(source), host(target)],
        proxy: ProxyConfig::Direct,
        max_attempts: 1,
        ..ClientOptions::default()
    })
    .unwrap();
    let access = RegistryAccess {
        host: host(target),
        ca_pem: None,
        credentials: kiti_registry::Credentials {
            username: "u".into(),
            password: "p".to_owned().into(),
        },
        backend: kiti_api::v1alpha1::RegistryBackend::Zot,
        upstream: Upstream::default(),
        mirrors: BTreeSet::new(),
        mirrors_file: None,
    };
    (client, access)
}

#[tokio::test]
async fn several_images_at_once_in_order() {
    let (source, target) = (MockServer::start().await, MockServer::start().await);
    // The first image is the slowest, so copies finish out of order.
    Mock::given(path_regex("^/v2/i0/"))
        .respond_with(image().set_delay(DELAY * 2))
        .with_priority(1)
        .mount(&source)
        .await;
    serve(&source, image().set_delay(DELAY)).await;
    serve(&target, image()).await;
    let (client, access) = setup(&source, &target);
    let images: BTreeSet<String> = (0..8)
        .map(|i| format!("{}/i{i}/app:1", host(&source)))
        .collect();
    let start = Instant::now();
    let out = mirror_images(&client, &access, &images).await.unwrap();
    // One after another takes nine delays.
    assert!(start.elapsed() < DELAY * 6, "{:?}", start.elapsed());
    let got: Vec<&String> = out.iter().map(|m| &m.source).collect();
    assert_eq!(got, images.iter().collect::<Vec<_>>());
    assert!(out.iter().all(|m| m.up_to_date));
}

#[tokio::test]
async fn the_first_failing_image_is_reported() {
    let (source, target) = (MockServer::start().await, MockServer::start().await);
    for (name, status, delay) in [("i1", 404, DELAY), ("i2", 403, Duration::ZERO)] {
        Mock::given(path_regex(format!("^/v2/{name}/")))
            .respond_with(ResponseTemplate::new(status).set_delay(delay))
            .with_priority(1)
            .mount(&source)
            .await;
    }
    serve(&source, image()).await;
    serve(&target, image()).await;
    let (client, access) = setup(&source, &target);
    let images: BTreeSet<String> = (0..4)
        .map(|i| format!("{}/i{i}/app:1", host(&source)))
        .collect();
    let err = mirror_images(&client, &access, &images).await.unwrap_err();
    assert!(
        matches!(&err, kiti_day0::Day0Error::Oci(OciError::NotFound { what }) if what.contains("/i1/")),
        "{err:?}"
    );
}

/// `x:1` and `x:1@sha256:…` push the same tag; the pinned one, later in
/// order, has to win however long the floating one takes.
#[tokio::test]
async fn images_of_one_repository_are_pushed_in_order() {
    let (source, target) = (MockServer::start().await, MockServer::start().await);
    let manifest = |n: u32| {
        format!(
            r#"{{"schemaVersion":2,"mediaType":"application/vnd.oci.image.manifest.v1+json","config":{{"mediaType":"application/vnd.oci.image.config.v1+json","digest":"sha256:{n:064}","size":2}},"layers":[]}}"#
        )
    };
    let digest = |m: &str| Digest::compute(Algorithm::Sha256, m.as_bytes()).to_string();
    let (floating, pinned) = (manifest(1), manifest(2));
    for (name, m, delay) in [
        ("1".to_owned(), &floating, DELAY),
        (digest(&floating), &floating, DELAY),
        (digest(&pinned), &pinned, Duration::ZERO),
    ] {
        Mock::given(path(format!("/v2/x/app/manifests/{name}")))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("docker-content-digest", digest(m).as_str())
                    .set_body_raw(m.as_str(), "application/vnd.oci.image.manifest.v1+json")
                    .set_delay(delay),
            )
            .mount(&source)
            .await;
    }
    // The target has the blobs, but no manifest yet.
    Mock::given(path_regex("/blobs/"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&target)
        .await;
    Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(201))
        .mount(&target)
        .await;
    let (client, access) = setup(&source, &target);
    let name = format!("{}/x/app:1", host(&source));
    let images = BTreeSet::from([name.clone(), format!("{name}@{}", digest(&pinned))]);
    let out = mirror_images(&client, &access, &images).await.unwrap();
    assert_eq!(out[1].digest, digest(&pinned));
    let tagged: Vec<String> = target
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "PUT" && r.url.path().ends_with("/manifests/1"))
        .map(|r| digest(std::str::from_utf8(&r.body).unwrap()))
        .collect();
    assert_eq!(tagged, [digest(&floating), digest(&pinned)]);
}

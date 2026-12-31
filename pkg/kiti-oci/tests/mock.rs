// SPDX-License-Identifier: Apache-2.0
//! Protocol tests against a mock registry.

use std::time::Duration;

use bytes::Bytes;
use kiti_artifact::{Algorithm, Digest};
use kiti_oci::{
    Client, ClientOptions, Credentials, OciError, ProxyConfig, PushOutcome, Reference, UploadMode,
};
use secrecy::SecretString;
use wiremock::matchers::{body_bytes, header, header_exists, method, path, query_param};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const MANIFEST: &str = r#"{"schemaVersion":2,"mediaType":"application/vnd.oci.image.manifest.v1+json","config":{"mediaType":"application/vnd.oci.image.config.v1+json","digest":"sha256:44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a","size":2},"layers":[]}"#;

fn host(server: &MockServer) -> String {
    server.uri().trim_start_matches("http://").to_owned()
}

fn opts(server: &MockServer) -> ClientOptions {
    ClientOptions {
        plain_http: vec![host(server)],
        proxy: ProxyConfig::Direct,
        initial_backoff: Duration::from_millis(1),
        max_backoff: Duration::from_millis(5),
        ..ClientOptions::default()
    }
}

fn repo(server: &MockServer) -> Reference {
    Reference::new(&host(server), "a/b").unwrap()
}

fn sha(data: &[u8]) -> Digest {
    Digest::compute(Algorithm::Sha256, data)
}

fn manifest_ok() -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "application/vnd.oci.image.manifest.v1+json")
        .set_body_bytes(MANIFEST.as_bytes())
}

#[tokio::test]
async fn bearer_token_flow_caches_and_refreshes() {
    let server = MockServer::start().await;
    let challenge = format!(
        r#"Bearer realm="{}/token",service="mock",scope="repository:a/b:pull""#,
        server.uri()
    );
    // Without a token: challenge.
    Mock::given(method("GET"))
        .and(path("/v2/a/b/manifests/1"))
        .respond_with(
            ResponseTemplate::new(401).insert_header("www-authenticate", challenge.as_str()),
        )
        .with_priority(10)
        .mount(&server)
        .await;
    // t1 is accepted once, then treated as expired.
    Mock::given(method("GET"))
        .and(path("/v2/a/b/manifests/1"))
        .and(header("authorization", "Bearer t1"))
        .respond_with(manifest_ok())
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/a/b/manifests/1"))
        .and(header("authorization", "Bearer t2"))
        .respond_with(manifest_ok())
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/token"))
        .and(query_param("service", "mock"))
        .and(query_param("scope", "repository:a/b:pull"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(r#"{"token":"t1","expires_in":300}"#),
        )
        .up_to_n_times(1)
        .with_priority(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"access_token":"t2"}"#))
        .with_priority(2)
        .expect(1)
        .mount(&server)
        .await;

    let client = Client::new(opts(&server)).unwrap();
    let r = repo(&server).with_tag("1").unwrap();
    let m = client.get_manifest(&r).await.unwrap();
    assert_eq!(m.digest, sha(MANIFEST.as_bytes()));
    assert_eq!(&m.bytes[..], MANIFEST.as_bytes());
    // Cached t1 is refused now: the client fetches t2 and retries.
    client.get_manifest(&r).await.unwrap();
    // t2 is cached: no further token request.
    client.get_manifest(&r).await.unwrap();

    let token_requests = server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|q| q.url.path() == "/token")
        .count();
    assert_eq!(token_requests, 2);
}

#[tokio::test]
async fn basic_auth_after_challenge_and_token_with_credentials() {
    let server = MockServer::start().await;
    Mock::given(method("HEAD"))
        .and(path(
            "/v2/a/b/blobs/sha256:44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a",
        ))
        .and(header("authorization", "Basic dTpwdw=="))
        .respond_with(ResponseTemplate::new(200).insert_header("content-length", "2"))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("HEAD"))
        .respond_with(
            ResponseTemplate::new(401).insert_header("www-authenticate", r#"Basic realm="zot""#),
        )
        .with_priority(10)
        .mount(&server)
        .await;
    let mut o = opts(&server);
    o.credentials.insert(
        host(&server),
        Credentials::new("u", SecretString::from("pw".to_owned())),
    );
    let client = Client::new(o).unwrap();
    let d: Digest = "sha256:44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a"
        .parse()
        .unwrap();
    assert_eq!(client.head_blob(&repo(&server), &d).await.unwrap(), Some(2));

    // Wrong credentials: a clear error, no secret in it.
    let mut o = opts(&server);
    o.credentials.insert(
        host(&server),
        Credentials::new("u", SecretString::from("nope".to_owned())),
    );
    let err = Client::new(o)
        .unwrap()
        .head_blob(&repo(&server), &d)
        .await
        .unwrap_err();
    assert!(
        matches!(err, OciError::Unauthorized { status: 401, .. }),
        "{err:?}"
    );
    assert!(!format!("{err:?} {err}").contains("nope"));
}

#[tokio::test]
async fn retries_on_5xx_and_429() {
    let server = MockServer::start().await;
    let blob = b"hello blob";
    let d = sha(blob);
    let p = format!("/v2/a/b/blobs/{d}");
    Mock::given(method("GET"))
        .and(path(p.as_str()))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(p.as_str()))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "0"))
        .up_to_n_times(1)
        .with_priority(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(p.as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(blob.as_slice()))
        .with_priority(3)
        .mount(&server)
        .await;
    let client = Client::new(opts(&server)).unwrap();
    let got = client
        .get_blob_bytes(&repo(&server), &d, Some(blob.len() as u64))
        .await
        .unwrap();
    assert_eq!(&got[..], blob);
    assert_eq!(server.received_requests().await.unwrap().len(), 3);

    // Attempts are bounded.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .expect(2)
        .mount(&server)
        .await;
    let client = Client::new(ClientOptions {
        max_attempts: 2,
        ..opts(&server)
    })
    .unwrap();
    let err = client
        .get_blob_bytes(&repo(&server), &d, None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, OciError::HttpStatus { status: 500, .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn digest_mismatch_is_rejected() {
    let server = MockServer::start().await;
    let d = sha(b"expected");
    Mock::given(method("GET"))
        .and(path(format!("/v2/a/b/blobs/{d}")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"tampered".as_slice()))
        .mount(&server)
        .await;
    let md = sha(b"some other manifest");
    Mock::given(method("GET"))
        .and(path(format!("/v2/a/b/manifests/{md}")))
        .respond_with(manifest_ok())
        .mount(&server)
        .await;
    let client = Client::new(opts(&server)).unwrap();
    let r = repo(&server);
    let err = client.get_blob_bytes(&r, &d, Some(8)).await.unwrap_err();
    assert!(matches!(err, OciError::DigestMismatch { .. }), "{err:?}");
    let err = client.get_blob_bytes(&r, &d, Some(7)).await.unwrap_err();
    assert!(matches!(err, OciError::SizeMismatch { .. }), "{err:?}");

    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("blob");
    let err = client
        .pull_blob_to_file(&r, &d, Some(8), &dest)
        .await
        .unwrap_err();
    assert!(matches!(err, OciError::DigestMismatch { .. }), "{err:?}");
    assert!(!dest.exists());
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        0,
        "temp file left behind"
    );

    let err = client
        .get_manifest(&r.clone().with_digest(md))
        .await
        .unwrap_err();
    assert!(matches!(err, OciError::DigestMismatch { .. }), "{err:?}");
}

#[tokio::test]
async fn monolithic_push() {
    let server = MockServer::start().await;
    let data = Bytes::from_static(b"0123456789");
    let d = sha(&data);
    Mock::given(method("HEAD"))
        .and(path(format!("/v2/a/b/blobs/{d}")))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v2/a/b/blobs/uploads/"))
        .respond_with(
            ResponseTemplate::new(202)
                .insert_header("location", "/v2/a/b/blobs/uploads/u1?_state=s"),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/v2/a/b/blobs/uploads/u1"))
        .and(query_param("_state", "s"))
        .and(query_param("digest", d.to_string()))
        .and(body_bytes(data.to_vec()))
        .respond_with(ResponseTemplate::new(201))
        .expect(1)
        .mount(&server)
        .await;
    let client = Client::new(opts(&server)).unwrap();
    let out = client
        .push_blob(&repo(&server), &d, data.clone())
        .await
        .unwrap();
    assert_eq!(out, PushOutcome::Uploaded { bytes: 10 });

    // Content that does not match the digest is never sent.
    let err = client
        .push_blob(&repo(&server), &d, Bytes::from_static(b"x"))
        .await
        .unwrap_err();
    assert!(matches!(err, OciError::DigestMismatch { .. }));
}

#[tokio::test]
async fn chunked_push_and_skip_existing() {
    let server = MockServer::start().await;
    let data = Bytes::from_static(b"0123456789");
    let d = sha(&data);
    Mock::given(method("HEAD"))
        .and(path(format!("/v2/a/b/blobs/{d}")))
        .respond_with(ResponseTemplate::new(404))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v2/a/b/blobs/uploads/"))
        .respond_with(ResponseTemplate::new(202).insert_header("location", "/up/0"))
        .mount(&server)
        .await;
    // Every PATCH moves the session to a new location.
    for (i, range) in ["0-3", "4-7", "8-9"].iter().enumerate() {
        Mock::given(method("PATCH"))
            .and(path(format!("/up/{i}")))
            .and(header("content-range", *range))
            .respond_with(
                ResponseTemplate::new(202)
                    .insert_header("location", format!("/up/{}", i + 1).as_str()),
            )
            .expect(1)
            .mount(&server)
            .await;
    }
    Mock::given(method("PUT"))
        .and(path("/up/3"))
        .and(query_param("digest", d.to_string()))
        .respond_with(ResponseTemplate::new(201))
        .expect(1)
        .mount(&server)
        .await;
    let client = Client::new(ClientOptions {
        upload: UploadMode::Chunked { chunk_size: 4 },
        ..opts(&server)
    })
    .unwrap();
    let out = client
        .push_blob(&repo(&server), &d, data.clone())
        .await
        .unwrap();
    assert_eq!(out, PushOutcome::Uploaded { bytes: 10 });

    let reqs = server.received_requests().await.unwrap();
    let patched: Vec<u8> = reqs
        .iter()
        .filter(|q| q.method.as_str() == "PATCH")
        .flat_map(|q: &Request| q.body.clone())
        .collect();
    assert_eq!(patched, data.to_vec());
    let put = reqs.iter().find(|q| q.method.as_str() == "PUT").unwrap();
    assert!(put.body.is_empty());

    // Now the blob exists: nothing is uploaded.
    Mock::given(method("HEAD"))
        .and(path(format!("/v2/a/b/blobs/{d}")))
        .respond_with(ResponseTemplate::new(200).insert_header("content-length", "10"))
        .mount(&server)
        .await;
    let before = server.received_requests().await.unwrap().len();
    let out = client.push_blob(&repo(&server), &d, data).await.unwrap();
    assert_eq!(out, PushOutcome::Skipped);
    assert_eq!(server.received_requests().await.unwrap().len(), before + 1);
}

#[tokio::test]
async fn tag_and_catalog_pagination() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/a/b/tags/list"))
        .and(query_param("last", "b"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"name":"a/b","tags":["c"]}"#))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/a/b/tags/list"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("link", r#"</v2/a/b/tags/list?last=b&n=1000>; rel="next""#)
                .set_body_string(r#"{"name":"a/b","tags":["a","b"]}"#),
        )
        .with_priority(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/_catalog"))
        .and(query_param("last", "x"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"repositories":["y"]}"#))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/_catalog"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header(
                    "link",
                    format!("<{}/v2/_catalog?last=x&n=1000>; rel=\"next\"", server.uri()).as_str(),
                )
                .set_body_string(r#"{"repositories":["a/b","x"]}"#),
        )
        .with_priority(2)
        .mount(&server)
        .await;
    let client = Client::new(opts(&server)).unwrap();
    assert_eq!(
        client.list_tags(&repo(&server)).await.unwrap(),
        ["a", "b", "c"]
    );
    assert_eq!(
        client.catalog(&host(&server)).await.unwrap(),
        ["a/b", "x", "y"]
    );
}

#[tokio::test]
async fn manifest_push_and_registry_errors() {
    let server = MockServer::start().await;
    let d = sha(MANIFEST.as_bytes());
    Mock::given(method("PUT"))
        .and(path("/v2/a/b/manifests/v1"))
        .and(header(
            "content-type",
            "application/vnd.oci.image.manifest.v1+json",
        ))
        .and(body_bytes(MANIFEST.as_bytes().to_vec()))
        .respond_with(
            ResponseTemplate::new(201)
                .insert_header("docker-content-digest", d.to_string().as_str()),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/a/b/manifests/missing"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/a/b/manifests/bad"))
        .and(header_exists("accept"))
        .respond_with(
            ResponseTemplate::new(400)
                .set_body_string(r#"{"errors":[{"code":"MANIFEST_INVALID","message":"nope"}]}"#),
        )
        .mount(&server)
        .await;
    let client = Client::new(opts(&server)).unwrap();
    let m = kiti_oci::Manifest::from_bytes(Bytes::from_static(MANIFEST.as_bytes()), None).unwrap();
    let r = repo(&server);
    assert_eq!(
        client
            .push_manifest(&r.clone().with_tag("v1").unwrap(), &m)
            .await
            .unwrap(),
        d
    );
    let err = client
        .get_manifest(&r.clone().with_tag("missing").unwrap())
        .await
        .unwrap_err();
    assert!(matches!(err, OciError::NotFound { .. }), "{err:?}");
    let err = client
        .get_manifest(&r.with_tag("bad").unwrap())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("MANIFEST_INVALID: nope"), "{err}");
}

#[tokio::test]
async fn auth_file_login_reaches_a_registry_requiring_auth() {
    let server = MockServer::start().await;
    // `u:pw`
    Mock::given(method("GET"))
        .and(path("/v2/a/b/tags/list"))
        .and(header("authorization", "Basic dTpwdw=="))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"name":"a/b","tags":["1"]}"#))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(401).insert_header("www-authenticate", r#"Basic realm="r""#),
        )
        .with_priority(10)
        .mount(&server)
        .await;
    let file = format!(
        r#"{{"auths": {{"http://{}": {{"auth": "dTpwdw=="}}}}}}"#,
        host(&server)
    );
    let mut o = opts(&server);
    o.credentials =
        kiti_oci::parse_auth_file(file.as_bytes(), std::path::Path::new("auth.json")).unwrap();
    let tags = Client::new(o)
        .unwrap()
        .list_tags(&repo(&server))
        .await
        .unwrap();
    assert_eq!(tags, ["1"]);
    // Anonymous: refused.
    let err = Client::new(opts(&server))
        .unwrap()
        .list_tags(&repo(&server))
        .await
        .unwrap_err();
    assert!(matches!(err, OciError::Unauthorized { .. }), "{err:?}");
}

#[tokio::test]
async fn explicit_proxy_with_login_is_used() {
    // The mock plays the proxy: plain-HTTP requests to another host arrive
    // with an absolute URI and the proxy login.
    let proxy = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/a/b/tags/list"))
        // `bob:s3cret`
        .and(header("proxy-authorization", "Basic Ym9iOnMzY3JldA=="))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"name":"a/b","tags":["p"]}"#))
        .mount(&proxy)
        .await;
    let o = ClientOptions {
        plain_http: vec!["registry.invalid:5000".into()],
        proxy: ProxyConfig::Explicit(kiti_oci::ExplicitProxy {
            http: Some(proxy.uri().parse().unwrap()),
            username: Some("bob".into()),
            password: Some(SecretString::from("s3cret".to_owned())),
            ..kiti_oci::ExplicitProxy::default()
        }),
        max_attempts: 1,
        ..ClientOptions::default()
    };
    let client = Client::new(o).unwrap();
    assert!(!format!("{client:?}").contains("s3cret"));
    let r = Reference::new("registry.invalid:5000", "a/b").unwrap();
    assert_eq!(client.list_tags(&r).await.unwrap(), ["p"]);
}

/// Options with a login for `server`.
fn opts_with_login(server: &MockServer) -> ClientOptions {
    let mut o = opts(server);
    o.credentials.insert(
        host(server),
        Credentials::new("u", SecretString::from("pw".to_owned())),
    );
    o
}

/// A registry that wants a `Basic` login and opens uploads at `location`.
async fn registry_uploading_to(location: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("HEAD"))
        .and(header("authorization", "Basic dTpwdw=="))
        .respond_with(ResponseTemplate::new(404))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v2/a/b/blobs/uploads/"))
        .and(header("authorization", "Basic dTpwdw=="))
        .respond_with(ResponseTemplate::new(202).insert_header("location", location))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(wiremock::matchers::any())
        .respond_with(
            ResponseTemplate::new(401).insert_header("www-authenticate", r#"Basic realm="r""#),
        )
        .with_priority(10)
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn the_login_does_not_follow_an_upload_to_another_origin() {
    let data = Bytes::from_static(b"0123456789");
    let d = sha(&data);
    for upload in [
        UploadMode::Monolithic,
        UploadMode::Chunked { chunk_size: 4 },
    ] {
        let store = MockServer::start().await;
        Mock::given(method("PATCH"))
            .respond_with(ResponseTemplate::new(202))
            .mount(&store)
            .await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(201))
            .expect(1)
            .mount(&store)
            .await;
        let server = registry_uploading_to(&format!("{}/up/1", store.uri())).await;
        let client = Client::new(ClientOptions {
            upload,
            ..opts_with_login(&server)
        })
        .unwrap();
        let out = client
            .push_blob(&repo(&server), &d, data.clone())
            .await
            .unwrap();
        assert_eq!(out, PushOutcome::Uploaded { bytes: 10 });
        for q in store.received_requests().await.unwrap() {
            assert!(
                !q.headers.contains_key("authorization"),
                "{upload:?}: login sent to another origin with {} {}",
                q.method,
                q.url
            );
        }
    }
}

#[tokio::test]
async fn an_upload_elsewhere_that_wants_a_login_is_explained() {
    let store = MockServer::start().await;
    Mock::given(method("PUT"))
        .respond_with(
            ResponseTemplate::new(401).insert_header("www-authenticate", r#"Basic realm="s""#),
        )
        .expect(1)
        .mount(&store)
        .await;
    let server = registry_uploading_to(&format!("{}/up/1", store.uri())).await;
    let data = Bytes::from_static(b"0123456789");
    let err = Client::new(opts_with_login(&server))
        .unwrap()
        .push_blob(&repo(&server), &sha(&data), data)
        .await
        .unwrap_err();
    let text = err.to_string();
    assert!(
        text.contains(&host(&server)) && text.contains(&host(&store)),
        "{text}"
    );
    assert!(!err.is_transient(), "{err:?}");
}

#[tokio::test]
async fn a_challenge_from_a_redirect_target_is_not_answered() {
    let d = sha(b"blob");
    let token_server = MockServer::start().await;
    for challenge in [
        format!(r#"Bearer realm="{}/token""#, token_server.uri()),
        r#"Basic realm="cdn""#.to_owned(),
    ] {
        let cdn = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(401).insert_header("www-authenticate", challenge.as_str()),
            )
            .expect(1)
            .mount(&cdn)
            .await;
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(307)
                    .insert_header("location", format!("{}/blob", cdn.uri()).as_str()),
            )
            .mount(&server)
            .await;
        let err = Client::new(opts_with_login(&server))
            .unwrap()
            .get_blob_bytes(&repo(&server), &d, None)
            .await
            .unwrap_err();
        assert!(
            token_server.received_requests().await.unwrap().is_empty(),
            "login sent to a realm the redirect target chose"
        );
        assert!(err.to_string().contains(&host(&cdn)), "{err}");
        // Not remembered as the registry's scheme either.
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn a_followed_redirect_carries_the_login_only_within_the_origin() {
    let blob = b"hello blob";
    let d = sha(blob);
    let cdn = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(blob.as_slice()))
        .expect(1)
        .mount(&cdn)
        .await;
    let server = MockServer::start().await;
    let redirect = |to: String| ResponseTemplate::new(307).insert_header("location", to.as_str());
    for (p, to) in [
        (format!("/v2/a/b/blobs/{d}"), "/moved".to_owned()),
        ("/moved".to_owned(), format!("{}/blob", cdn.uri())),
    ] {
        Mock::given(method("GET"))
            .and(path(p))
            .and(header("authorization", "Basic dTpwdw=="))
            .respond_with(redirect(to))
            .with_priority(1)
            .expect(1)
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(401).insert_header("www-authenticate", r#"Basic realm="r""#),
        )
        .with_priority(10)
        .mount(&server)
        .await;
    let got = Client::new(opts_with_login(&server))
        .unwrap()
        .get_blob_bytes(&repo(&server), &d, None)
        .await
        .unwrap();
    assert_eq!(&got[..], blob);
    let reqs = cdn.received_requests().await.unwrap();
    assert!(!reqs[0].headers.contains_key("authorization"));
}

/// A registry that takes any `Basic` login, or asks for a token.
async fn registry_with_login(challenge: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"token":"tok-of-mock"}"#))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(header_exists("authorization"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"name":"a/b","tags":[]}"#))
        .with_priority(2)
        .mount(&server)
        .await;
    let challenge = challenge.replace("{server}", &server.uri());
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(401).insert_header("www-authenticate", challenge.as_str()),
        )
        .with_priority(3)
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn an_auth_file_login_is_masked_once_used() {
    use base64::Engine as _;
    let json_key = r#"{
  "type": "service_account",
  "project_id": "my-edge-project",
  "private_key": "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0B\n-----END PRIVATE KEY-----\n",
  "token_uri": "https://oauth2.googleapis.com/token"
}"#;
    let shown = |s: &str| kiti_core::redact::redact(s).into_owned();
    for (user, password, challenge, secret) in [
        ("u", "basic-pw-42", r#"Basic realm="r""#, "basic-pw-42"),
        (
            "u",
            "token-pw-43",
            r#"Bearer realm="{server}/token""#,
            "token-pw-43",
        ),
        (
            "_json_key",
            json_key,
            r#"Basic realm="r""#,
            "MIIEvQIBADANBgkqhkiG9w0B",
        ),
    ] {
        let server = registry_with_login(challenge).await;
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
        let file = serde_json::json!({"auths": {
            host(&server): {"auth": auth},
            "other.example": {"username": "x", "password": "cluster"},
        }});
        let mut o = opts(&server);
        o.credentials = kiti_oci::parse_auth_file(
            file.to_string().as_bytes(),
            std::path::Path::new("auth.json"),
        )
        .unwrap();
        let line = format!("rejected {secret} for {user}");
        assert_eq!(shown(&line), line, "masked before use");
        let client = Client::new(o).unwrap();
        client.list_tags(&repo(&server)).await.unwrap();
        assert_eq!(shown(&line), format!("rejected *** for {user}"));
        // Neither another registry's login nor ordinary lines of a key file.
        for plain in ["kiti-cluster-1", r#"  "type": "service_account","#] {
            assert_eq!(shown(plain), plain);
        }
    }
}

/// A registry that answers the closing `PUT` of an upload after `delay`.
async fn registry_storing_for(delay: Duration) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("HEAD"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(202).insert_header("location", "/up"))
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .respond_with(ResponseTemplate::new(202).insert_header("location", "/up"))
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(201).set_delay(delay))
        .mount(&server)
        .await;
    server
}

/// Clients for both ways to upload, noticing a stall after `read_timeout`.
fn uploading_clients(host: &str, read_timeout: Duration) -> [Client; 2] {
    [
        UploadMode::Monolithic,
        UploadMode::Chunked {
            chunk_size: 16 << 20,
        },
    ]
    .map(|upload| {
        Client::new(ClientOptions {
            plain_http: vec![host.to_owned()],
            proxy: ProxyConfig::Direct,
            read_timeout,
            max_attempts: 1,
            upload,
            ..ClientOptions::default()
        })
        .unwrap()
    })
}

#[tokio::test]
async fn storing_a_large_upload_may_take_longer_than_the_read_timeout() {
    let server = registry_storing_for(Duration::from_millis(600)).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("blob");
    for client in uploading_clients(&host(&server), Duration::from_millis(200)) {
        let large = vec![7u8; 8 << 20];
        std::fs::write(&file, &large).unwrap();
        let out = client
            .push_blob_file(&repo(&server), &sha(&large), &file)
            .await
            .unwrap();
        assert_eq!(out, PushOutcome::Uploaded { bytes: 8 << 20 });

        // A registry that stops answering is still noticed.
        std::fs::write(&file, b"small").unwrap();
        let err = client
            .push_blob_file(&repo(&server), &sha(b"small"), &file)
            .await
            .unwrap_err();
        assert!(matches!(err, OciError::UploadStalled { .. }), "{err:?}");
    }
}

/// A registry reading uploads at 1 MiB per `pause`, and nothing more after
/// `stall_after` bytes of one. Its `host:port`; it runs until the test
/// process ends.
fn slow_registry(pause: Duration, stall_after: usize) -> String {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let host = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for tcp in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut r = BufReader::new(tcp);
                let (mut verb, mut left) = (String::new(), 0usize);
                r.read_line(&mut verb)?;
                loop {
                    let mut line = String::new();
                    r.read_line(&mut line)?;
                    let line = line.trim().to_ascii_lowercase();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(n) = line.strip_prefix("content-length:") {
                        left = n.trim().parse().unwrap();
                    }
                }
                let (mut buf, mut read) = (vec![0u8; 1 << 20], 0);
                while left > 0 {
                    if read >= stall_after {
                        std::thread::sleep(Duration::from_mins(1));
                    }
                    let n = left.min(buf.len());
                    r.read_exact(&mut buf[..n])?;
                    (left, read) = (left - n, read + n);
                    std::thread::sleep(pause);
                }
                let status = match verb.split(' ').next().unwrap() {
                    "HEAD" => 404,
                    "PUT" => 201,
                    _ => 202,
                };
                write!(
                    r.get_mut(),
                    "HTTP/1.1 {status} X\r\nlocation: /up\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                )
            });
        }
    });
    host
}

/// Pushes 32 MiB, more than the sockets buffer.
async fn push_32_mib(client: &Client, host: &str) -> Result<PushOutcome, OciError> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("blob");
    let data = vec![0u8; 32 << 20];
    std::fs::write(&file, &data).unwrap();
    let r = Reference::new(host, "a/b").unwrap();
    let digest = sha(&data);
    let push = client.push_blob_file(&r, &digest, &file);
    tokio::time::timeout(Duration::from_secs(10), push)
        .await
        .expect("the stall was not noticed")
}

#[tokio::test]
async fn a_slow_but_steady_upload_passes() {
    let host = slow_registry(Duration::from_millis(50), usize::MAX);
    for client in uploading_clients(&host, Duration::from_millis(600)) {
        let out = push_32_mib(&client, &host).await.unwrap();
        assert_eq!(out, PushOutcome::Uploaded { bytes: 32 << 20 });
    }
}

#[tokio::test]
async fn an_upload_that_stalls_midway_fails_promptly() {
    let host = slow_registry(Duration::ZERO, 2 << 20);
    for client in uploading_clients(&host, Duration::from_millis(300)) {
        let err = push_32_mib(&client, &host).await.unwrap_err();
        assert!(matches!(err, OciError::UploadStalled { .. }), "{err:?}");
        assert!(err.is_transient());
    }
}

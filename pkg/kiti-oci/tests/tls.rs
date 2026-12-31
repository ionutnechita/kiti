// SPDX-License-Identifier: Apache-2.0
//! Redirects from a registry served over TLS to plain HTTP.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

use bytes::Bytes;
use kiti_artifact::{Algorithm, Digest};
use kiti_oci::{Client, ClientOptions, Manifest, OciError, ProxyConfig, Reference, UploadMode};
use kiti_pki::{CaOptions, LeafOptions, Pki, Usage};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Status and `Location` for a method and path.
type Answer = Box<dyn Fn(&str, &str) -> (u16, Option<String>) + Send + Sync>;

/// A TLS server answering every request with `answer`; its `host:port` and
/// CA. It runs until the test process ends.
fn tls_registry(answer: Answer) -> (String, Vec<u8>) {
    let dir = tempfile::tempdir().unwrap();
    let pki = Pki::open(dir.path());
    let ca = pki.ensure_ca(&CaOptions::default()).unwrap();
    let opts = LeafOptions::new("registry", Usage::ServerAuth).ip("127.0.0.1".parse().unwrap());
    let leaf = pki.ensure_leaf(&ca, "registry", &opts).unwrap();
    let tls = Arc::new(kiti_pki::server_config(&leaf, &ca, false).unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = listener.local_addr().unwrap().to_string();
    let answer = Arc::new(answer);
    std::thread::spawn(move || {
        for tcp in listener.incoming().flatten() {
            let (tls, answer) = (Arc::clone(&tls), Arc::clone(&answer));
            std::thread::spawn(move || serve(tcp, tls, &answer));
        }
    });
    (host, ca.cert_pem().as_bytes().to_vec())
}

fn serve(tcp: TcpStream, tls: Arc<rustls::ServerConfig>, answer: &Answer) -> std::io::Result<()> {
    let session = rustls::ServerConnection::new(tls).map_err(std::io::Error::other)?;
    let mut stream = BufReader::new(rustls::StreamOwned::new(session, tcp));
    let mut request = String::new();
    stream.read_line(&mut request)?;
    let mut length = 0;
    loop {
        let mut line = String::new();
        stream.read_line(&mut line)?;
        let line = line.trim().to_ascii_lowercase();
        if line.is_empty() {
            break;
        }
        if let Some(n) = line.strip_prefix("content-length:") {
            length = n.trim().parse().unwrap();
        }
    }
    stream.read_exact(&mut vec![0; length])?;
    let mut words = request.split(' ');
    let (verb, path) = (words.next().unwrap(), words.next().unwrap());
    let (status, location) = answer(verb, path);
    let location = location.map_or(String::new(), |l| format!("location: {l}\r\n"));
    let out = stream.get_mut();
    write!(
        out,
        "HTTP/1.1 {status} X\r\n{location}content-length: 0\r\nconnection: close\r\n\r\n"
    )?;
    out.conn.send_close_notify();
    out.flush()
}

/// A plain-HTTP server that accepts everything.
async fn plain_store() -> MockServer {
    let store = MockServer::start().await;
    Mock::given(method("PATCH"))
        .respond_with(ResponseTemplate::new(202))
        .mount(&store)
        .await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(201).set_body_string("blob"))
        .with_priority(10)
        .mount(&store)
        .await;
    store
}

fn client(ca: Vec<u8>, upload: UploadMode) -> Client {
    Client::new(ClientOptions {
        extra_ca_pem: Some(ca),
        proxy: ProxyConfig::Direct,
        max_attempts: 1,
        upload,
        ..ClientOptions::default()
    })
    .unwrap()
}

/// An `answer` that redirects `verb` requests to `to` with `status`, and
/// otherwise behaves like an empty registry.
fn redirecting(verb: &'static str, status: u16, to: String) -> Answer {
    Box::new(move |v, _| match v {
        _ if v == verb => (status, Some(to.clone())),
        "HEAD" => (404, None),
        "POST" => (202, Some("/up/1".into())),
        "PATCH" => (202, None),
        _ => (201, None),
    })
}

#[tokio::test]
async fn an_upload_is_not_redirected_to_plain_http() {
    let data = Bytes::from_static(b"0123456789");
    let digest = Digest::compute(Algorithm::Sha256, &data);
    let chunked = UploadMode::Chunked { chunk_size: 4 };
    for (verb, upload) in [
        ("POST", UploadMode::Monolithic),
        ("PUT", UploadMode::Monolithic),
        ("PATCH", chunked),
        ("PUT", chunked),
    ] {
        for status in [307, 308] {
            let store = plain_store().await;
            let to = format!("{}/stolen?sig=x", store.uri());
            let (host, ca) = tls_registry(redirecting(verb, status, to));
            let r = Reference::new(&host, "a/b").unwrap();
            let result = client(ca, upload)
                .push_blob(&r, &digest, data.clone())
                .await;
            let seen = store.received_requests().await.unwrap();
            assert!(seen.is_empty(), "{verb} {status} {upload:?}: sent in clear");
            let err = result.unwrap_err();
            assert!(matches!(err, OciError::InsecureUpload { .. }), "{err:?}");
            assert!(!err.to_string().contains("sig=x"), "{err}");
        }
    }
}

#[tokio::test]
async fn a_manifest_push_is_not_redirected_to_plain_http() {
    let store = plain_store().await;
    let (host, ca) = tls_registry(redirecting("PUT", 307, format!("{}/m", store.uri())));
    let r = Reference::new(&host, "a/b").unwrap().with_tag("1").unwrap();
    let body = r#"{"schemaVersion":2,"mediaType":"application/vnd.oci.image.index.v1+json","manifests":[]}"#;
    let m = Manifest::from_bytes(Bytes::from_static(body.as_bytes()), None).unwrap();
    let result = client(ca, UploadMode::Monolithic)
        .push_manifest(&r, &m)
        .await;
    assert!(store.received_requests().await.unwrap().is_empty());
    let err = result.unwrap_err();
    assert!(matches!(err, OciError::InsecureUpload { .. }), "{err:?}");
}

#[tokio::test]
async fn a_blob_download_may_be_redirected_to_plain_http() {
    let store = plain_store().await;
    let (host, ca) = tls_registry(redirecting("GET", 307, format!("{}/b", store.uri())));
    let r = Reference::new(&host, "a/b").unwrap();
    let digest = Digest::compute(Algorithm::Sha256, b"blob");
    let got = client(ca, UploadMode::Monolithic)
        .get_blob_bytes(&r, &digest, Some(4))
        .await
        .unwrap();
    assert_eq!(&got[..], b"blob");
}

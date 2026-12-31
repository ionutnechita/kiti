// SPDX-License-Identifier: Apache-2.0
//! Copies between two in-memory registries: what is asked of the source,
//! and what counts as already mirrored.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kiti_artifact::{Algorithm, Digest};
use kiti_oci::{
    Client, ClientOptions, CopyOptions, ExplicitProxy, OciError, Platforms, ProxyConfig, Reference,
};
use serde_json::json;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const IMAGE: &str = "application/vnd.oci.image.manifest.v1+json";
const INDEX: &str = "application/vnd.oci.image.index.v1+json";

fn sha(data: &[u8]) -> String {
    Digest::compute(Algorithm::Sha256, data).to_string()
}

/// One repository, `a/b`.
#[derive(Default)]
struct Store {
    /// By digest and by tag.
    manifests: BTreeMap<String, Vec<u8>>,
    blobs: BTreeMap<String, Vec<u8>>,
}

impl Store {
    fn manifest(&mut self, doc: &serde_json::Value) -> (String, usize) {
        let data = serde_json::to_vec(doc).unwrap();
        let digest = sha(&data);
        let size = data.len();
        self.manifests.insert(digest.clone(), data);
        (digest, size)
    }

    /// An image with a config and one layer of its own.
    fn image(&mut self, name: &str) -> (String, usize) {
        let blob = |s: &mut Self, data: String| {
            let digest = sha(data.as_bytes());
            let size = data.len();
            s.blobs.insert(digest.clone(), data.into_bytes());
            json!({"mediaType": "application/octet-stream", "digest": digest, "size": size})
        };
        let config = blob(self, format!("config of {name}"));
        let layer = blob(self, format!("layer of {name}"));
        self.manifest(&json!({
            "schemaVersion": 2, "mediaType": IMAGE, "config": config, "layers": [layer],
        }))
    }

    /// A two-platform index; its digest and those of its images.
    fn index(&mut self) -> (String, [String; 2]) {
        let images = ["amd64", "arm64"].map(|arch| (arch, self.image(arch)));
        let list: Vec<_> = images
            .iter()
            .map(|(arch, (digest, size))| {
                json!({"mediaType": IMAGE, "digest": digest, "size": size,
                       "platform": {"os": "linux", "architecture": arch}})
            })
            .collect();
        let (digest, _) =
            self.manifest(&json!({"schemaVersion": 2, "mediaType": INDEX, "manifests": list}));
        (digest, images.map(|(_, (d, _))| d))
    }

    fn tag(&mut self, tag: &str, digest: &str) {
        let data = self.manifests[digest].clone();
        self.manifests.insert(tag.to_owned(), data);
    }
}

#[derive(Clone, Default)]
struct Registry(Arc<Mutex<Store>>);

impl Respond for Registry {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let mut store = self.0.lock().unwrap();
        let path = req.url.path().strip_prefix("/v2/a/b/").unwrap().to_owned();
        let (kind, name) = path.split_once('/').unwrap();
        let query = req.url.query_pairs().find(|(k, _)| k == "digest");
        match (req.method.as_str(), kind, name) {
            ("POST", ..) => {
                ResponseTemplate::new(202).insert_header("location", "/v2/a/b/blobs/uploads/1")
            }
            ("PUT", "blobs", _) => {
                let digest = query.unwrap().1.into_owned();
                assert_eq!(digest, sha(&req.body));
                store.blobs.insert(digest, req.body.clone());
                ResponseTemplate::new(201)
            }
            ("PUT", ..) => {
                store.manifests.insert(sha(&req.body), req.body.clone());
                store.manifests.insert(name.to_owned(), req.body.clone());
                ResponseTemplate::new(201)
            }
            (_, "manifests", _) => match store.manifests.get(name) {
                Some(m) => {
                    let doc: serde_json::Value = serde_json::from_slice(m).unwrap();
                    ResponseTemplate::new(200)
                        .insert_header("docker-content-digest", sha(m).as_str())
                        .set_body_raw(m.clone(), doc["mediaType"].as_str().unwrap())
                }
                None => ResponseTemplate::new(404),
            },
            _ => match store.blobs.get(name) {
                Some(b) => ResponseTemplate::new(200).set_body_bytes(b.clone()),
                None => ResponseTemplate::new(404),
            },
        }
    }
}

impl Registry {
    async fn start(&self) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(self.clone())
            .mount(&server)
            .await;
        server
    }
}

fn host(server: &MockServer) -> String {
    server.uri().trim_start_matches("http://").to_owned()
}

fn client(plain_http: &[&str]) -> Client {
    Client::new(ClientOptions {
        plain_http: plain_http.iter().map(|h| (*h).to_owned()).collect(),
        proxy: ProxyConfig::Direct,
        max_attempts: 1,
        initial_backoff: Duration::from_millis(1),
        max_backoff: Duration::from_millis(5),
        ..ClientOptions::default()
    })
    .unwrap()
}

fn tagged(host: &str) -> Reference {
    Reference::parse(&format!("{host}/a/b:1")).unwrap()
}

fn pinned(host: &str, digest: &str) -> Reference {
    tagged(host).with_digest(digest.parse().unwrap())
}

/// Refuses connections (a freed ephemeral port could be another test's
/// server by now).
const GONE: &str = "127.0.0.1:1";

fn only(platforms: &[&str]) -> CopyOptions {
    CopyOptions {
        platforms: Platforms::List(platforms.iter().map(|p| p.parse().unwrap()).collect()),
        ..CopyOptions::default()
    }
}

async fn requests(server: &MockServer) -> usize {
    server.received_requests().await.unwrap().len()
}

#[tokio::test]
async fn a_mirrored_digest_needs_no_upstream_request() {
    let (up, local) = (Registry::default(), Registry::default());
    let (index, _) = up.0.lock().unwrap().index();
    let (src, dst) = (up.start().await, local.start().await);
    let (sh, dh) = (host(&src), host(&dst));
    let c = client(&[&sh, &dh]);
    let first = c
        .copy(&pinned(&sh, &index), &tagged(&dh), &CopyOptions::default())
        .await
        .unwrap();
    assert_eq!((first.manifests_copied, first.blobs_copied), (3, 4));

    let before = requests(&src).await;
    let again = c
        .copy(&pinned(&sh, &index), &tagged(&dh), &CopyOptions::default())
        .await
        .unwrap();
    assert_eq!(requests(&src).await - before, 0, "upstream requests");
    assert_eq!(again.digest.to_string(), index);
    assert_eq!(
        (
            again.manifests_copied,
            again.blobs_copied,
            again.bytes_copied
        ),
        (0, 0, 0)
    );

    // Offline, also under a tag the registry does not have yet.
    let c = client(&[GONE, &dh]);
    let r = c
        .copy(
            &pinned(GONE, &index),
            &tagged(&dh).with_tag("2").unwrap(),
            &CopyOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!((r.manifests_copied, r.blobs_copied), (1, 0), "only the tag");
    assert!(local.0.lock().unwrap().manifests.contains_key("2"));
}

#[tokio::test]
async fn an_incomplete_mirror_is_not_accepted_and_is_repaired() {
    let up = Registry::default();
    let (index, [amd, arm]) = up.0.lock().unwrap().index();
    let layer = sha(b"layer of arm64");
    let src = up.start().await;
    let sh = host(&src);
    for missing in [&arm, &layer] {
        let local = Registry::default();
        {
            let (u, mut l) = (up.0.lock().unwrap(), local.0.lock().unwrap());
            l.manifests = u.manifests.clone();
            l.blobs = u.blobs.clone();
            l.tag("1", &index);
            assert!(l.manifests.remove(missing).is_some() || l.blobs.remove(missing).is_some());
        }
        let dst = local.start().await;
        let dh = host(&dst);

        for src in [pinned(GONE, &index), tagged(GONE)] {
            let err = client(&[GONE, &dh])
                .copy(&src, &tagged(&dh), &CopyOptions::default())
                .await
                .unwrap_err();
            assert!(matches!(err, OciError::Transport { .. }), "{err:?}");
        }

        client(&[&sh, &dh])
            .copy(&pinned(&sh, &index), &tagged(&dh), &CopyOptions::default())
            .await
            .unwrap();
        let l = local.0.lock().unwrap();
        assert!(l.manifests.contains_key(&amd) && l.manifests.contains_key(&arm));
        assert!(l.blobs.contains_key(&layer));
    }
}

#[tokio::test]
async fn platform_lists_still_filter() {
    let (up, local) = (Registry::default(), Registry::default());
    let index = {
        let mut u = up.0.lock().unwrap();
        let (index, _) = u.index();
        u.tag("1", &index);
        index
    };
    let (src, dst) = (up.start().await, local.start().await);
    let (sh, dh) = (host(&src), host(&dst));
    let c = client(&[&sh, &dh]);
    // The whole index is mirrored, but a filtered one was asked for.
    c.copy(&pinned(&sh, &index), &tagged(&dh), &CopyOptions::default())
        .await
        .unwrap();
    let one = c
        .copy(&pinned(&sh, &index), &tagged(&dh), &only(&["linux/amd64"]))
        .await
        .unwrap();
    assert!(one.filtered);
    assert_ne!(one.digest.to_string(), index);

    // Offline the filtered index serves the tag for its own platform only,
    // and never stands in for the pinned digest.
    local.0.lock().unwrap().manifests.remove(&index).unwrap();
    let c = client(&[GONE, &dh]);
    let r = c
        .copy(&tagged(GONE), &tagged(&dh), &only(&["linux/amd64"]))
        .await
        .unwrap();
    assert_eq!(r.digest, one.digest);
    for (src, platforms) in [
        (tagged(GONE), &["linux/amd64", "linux/arm64"][..]),
        (pinned(GONE, &index), &["linux/amd64"]),
    ] {
        let err = c
            .copy(&src, &tagged(&dh), &only(platforms))
            .await
            .unwrap_err();
        assert!(matches!(err, OciError::Transport { .. }), "{err:?}");
    }
}

#[tokio::test]
async fn a_mirrored_tag_serves_only_while_the_upstream_is_unreachable() {
    let (up, local) = (Registry::default(), Registry::default());
    let old = {
        let mut l = local.0.lock().unwrap();
        let (old, _) = l.image("old");
        l.tag("1", &old);
        old
    };
    let dst = local.start().await;
    let dh = host(&dst);
    let all = CopyOptions::default();

    let c = client(&[GONE, &dh]);
    let r = c.copy(&tagged(GONE), &tagged(&dh), &all).await.unwrap();
    assert_eq!(r.digest.to_string(), old);
    assert_eq!((r.manifests_copied, r.blobs_copied), (0, 0));
    // Nothing mirrored: the upstream's error, not the registry's 404.
    let err = c
        .copy(
            &tagged(GONE).with_tag("2").unwrap(),
            &tagged(&dh).with_tag("2").unwrap(),
            &all,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&err, OciError::Transport { url, .. } if url.contains(GONE)),
        "{err:?}"
    );

    // An upstream that answers, whatever it says, is believed.
    let src = up.start().await;
    let sh = host(&src);
    let err = client(&[&sh, &dh])
        .copy(&tagged(&sh), &tagged(&dh), &all)
        .await
        .unwrap_err();
    assert!(matches!(err, OciError::NotFound { .. }), "{err:?}");
    for status in [401, 403, 500] {
        let refusing = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(status))
            .mount(&refusing)
            .await;
        let rh = host(&refusing);
        let r = client(&[&rh, &dh])
            .copy(&tagged(&rh), &tagged(&dh), &all)
            .await;
        assert!(r.is_err(), "HTTP {status}");
    }
    // So is a failed TLS handshake: something is there, but wrong.
    let err = client(&[&dh])
        .copy(&tagged(&sh), &tagged(&dh), &all)
        .await
        .unwrap_err();
    assert!(matches!(err, OciError::Transport { .. }), "{err:?}");

    // And it moves the tag when it has a newer image.
    let new = {
        let mut u = up.0.lock().unwrap();
        let (new, _) = u.image("new");
        u.tag("1", &new);
        new
    };
    let r = client(&[&sh, &dh])
        .copy(&tagged(&sh), &tagged(&dh), &all)
        .await
        .unwrap();
    assert_eq!(r.digest.to_string(), new);
    assert_eq!(sha(&local.0.lock().unwrap().manifests["1"]), new);
}

/// Accepts connections, reads the request and answers with `answer` (then
/// closes), or never when there is none. Counts the connections.
async fn raw_server(answer: Option<&'static str>) -> (String, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((mut conn, _)) = listener.accept().await {
            seen.fetch_add(1, Ordering::SeqCst);
            match answer {
                Some(a) => {
                    let _ = conn.read(&mut [0; 4096]).await;
                    let _ = conn.write_all(a.as_bytes()).await;
                }
                None => open.push(conn),
            }
        }
    });
    (addr, count)
}

/// A client reaching everything but `local` through the proxy at `proxy`.
fn proxied(proxy: &str, local: &str) -> Client {
    Client::new(ClientOptions {
        plain_http: vec![local.to_owned()],
        no_proxy: vec![local.to_owned()],
        proxy: ProxyConfig::Explicit(ExplicitProxy {
            https: Some(format!("http://{proxy}").parse().unwrap()),
            ..ExplicitProxy::default()
        }),
        max_attempts: 1,
        ..ClientOptions::default()
    })
    .unwrap()
}

/// A registry with an image under the tags `1` and `2`.
async fn mirrored() -> MockServer {
    let local = Registry::default();
    {
        let mut l = local.0.lock().unwrap();
        let (d, _) = l.image("old");
        l.tag("1", &d);
        l.tag("2", &d);
    }
    local.start().await
}

#[tokio::test]
async fn only_silence_counts_as_unreachable() {
    let dst = mirrored().await;
    let dh = host(&dst);
    let all = CopyOptions::default();
    let upstream = tagged("registry.invalid");

    // Nothing there: no such name, a proxy that refuses the connection.
    for c in [client(&[&dh]), proxied(GONE, &dh)] {
        c.copy(&upstream, &tagged(&dh), &all).await.unwrap();
    }
    // The scheme's default port may be written out.
    proxied(GONE, &dh)
        .copy(&tagged("registry.invalid:443"), &tagged(&dh), &all)
        .await
        .unwrap();
    // A proxy that answers, whatever it says.
    for answer in [
        "HTTP/1.1 407 Proxy Authentication Required\r\n\r\n",
        "HTTP/1.1 403 Forbidden\r\n\r\n",
        "HTTP/1.1 502 Bad Gateway\r\n\r\n",
        "",
    ] {
        let (proxy, _) = raw_server(Some(answer)).await;
        let r = proxied(&proxy, &dh)
            .copy(&upstream, &tagged(&dh), &all)
            .await;
        assert!(r.is_err(), "{answer:?}: {r:?}");
    }
    // A peer that closes during the TLS handshake.
    let (peer, _) = raw_server(Some("")).await;
    let r = client(&[&dh])
        .copy(&tagged(&peer), &tagged(&dh), &all)
        .await;
    assert!(r.is_err(), "{r:?}");
}

#[tokio::test]
async fn an_unreachable_registry_is_waited_for_once() {
    let dst = mirrored().await;
    let dh = host(&dst);
    let all = CopyOptions::default();
    let (silent, connections) = raw_server(None).await;
    let c = Client::new(ClientOptions {
        connect_timeout: Duration::from_millis(200),
        read_timeout: Duration::from_millis(200),
        ..client(&[&dh]).options().clone()
    })
    .unwrap();
    let copy = |tag: &'static str| {
        let (c, src, dst, all) = (&c, tagged(&silent), tagged(&dh), &all);
        async move {
            c.copy(
                &src.with_tag(tag).unwrap(),
                &dst.with_tag(tag).unwrap(),
                all,
            )
            .await
        }
    };
    copy("1").await.unwrap();
    let after_first = connections.load(Ordering::SeqCst);
    assert!(after_first > 0);
    copy("2").await.unwrap();
    assert_eq!(connections.load(Ordering::SeqCst), after_first);
    // An image that is not mirrored still asks, and fails.
    copy("3").await.unwrap_err();
    assert!(connections.load(Ordering::SeqCst) > after_first);
}

#[tokio::test]
async fn a_registry_that_answers_again_is_asked_again() {
    let dst = mirrored().await;
    let dh = host(&dst);
    let up = Registry::default();
    let new = {
        let mut u = up.0.lock().unwrap();
        let (new, _) = u.image("new");
        u.tag("1", &new);
        u.tag("3", &new);
        new
    };
    let src = up.start().await;
    // In front of the upstream: silent until `back`.
    let back = Arc::new(AtomicBool::new(false));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let front = listener.local_addr().unwrap().to_string();
    let (answers, upstream) = (back.clone(), host(&src));
    tokio::spawn(async move {
        let mut silent = Vec::new();
        while let Ok((mut conn, _)) = listener.accept().await {
            if !answers.load(Ordering::SeqCst) {
                silent.push(conn);
                continue;
            }
            let mut to = tokio::net::TcpStream::connect(&upstream).await.unwrap();
            tokio::spawn(async move { tokio::io::copy_bidirectional(&mut conn, &mut to).await });
        }
    });
    let c = Client::new(ClientOptions {
        read_timeout: Duration::from_millis(500),
        ..client(&[&front, &dh]).options().clone()
    })
    .unwrap();
    let copy = async |tag: &str| {
        let (src, dst) = (tagged(&front), tagged(&dh));
        let all = CopyOptions::default();
        c.copy(
            &src.with_tag(tag).unwrap(),
            &dst.with_tag(tag).unwrap(),
            &all,
        )
        .await
        .unwrap()
        .digest
        .to_string()
    };
    assert_ne!(copy("1").await, new);
    back.store(true, Ordering::SeqCst);
    // Not mirrored, so the upstream is asked; from then on, for every image.
    assert_eq!(copy("3").await, new);
    assert_eq!(copy("1").await, new);
}

#[tokio::test]
async fn a_registry_that_answered_is_not_excused_by_its_token_server() {
    let dst = mirrored().await;
    let dh = host(&dst);
    let src = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(401).insert_header(
            "www-authenticate",
            format!(r#"Bearer realm="http://{GONE}/token",service="s""#).as_str(),
        ))
        .mount(&src)
        .await;
    let sh = host(&src);
    let r = client(&[&sh, &dh])
        .copy(&tagged(&sh), &tagged(&dh), &CopyOptions::default())
        .await;
    assert!(r.is_err(), "{r:?}");
}

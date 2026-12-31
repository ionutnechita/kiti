// SPDX-License-Identifier: Apache-2.0
//! Files pushed as artifacts and pulled back, against a small in-memory
//! registry.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::{Arc, Mutex};

use kiti_artifact::{Algorithm, Digest};
use kiti_oci::file::{FILE_ARTIFACT, FILE_LAYER};
use kiti_oci::manifest::OCI_MANIFEST;
use kiti_oci::{Client, ClientOptions, ManifestKind, OciError, ProxyConfig, Reference};
use wiremock::matchers::{any, method};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const REPO: &str = "files/fw";

/// `blobs/<digest>` and `manifests/<tag or digest>` of one repository.
#[derive(Clone, Default)]
struct Store(Arc<Mutex<HashMap<String, Vec<u8>>>>);

impl Store {
    fn set(&self, key: &str, data: &[u8]) {
        self.0.lock().unwrap().insert(key.into(), data.to_vec());
    }

    fn answer(&self, q: &Request) -> ResponseTemplate {
        let path = q.url.path();
        let Some(key) = path.strip_prefix(&format!("/v2/{REPO}/")) else {
            return ResponseTemplate::new(404);
        };
        match q.method.as_str() {
            "POST" => ResponseTemplate::new(202).insert_header("location", path),
            "PUT" if key == "blobs/uploads/" => {
                let digest = q.url.query_pairs().find(|(k, _)| k == "digest").unwrap().1;
                if sha(&q.body).to_string() != digest {
                    return ResponseTemplate::new(400);
                }
                self.set(&format!("blobs/{digest}"), &q.body);
                ResponseTemplate::new(201)
            }
            "PUT" => {
                self.set(key, &q.body);
                self.set(&format!("manifests/{}", sha(&q.body)), &q.body);
                ResponseTemplate::new(201)
            }
            _ => match self.0.lock().unwrap().get(key) {
                Some(data) => {
                    let r = ResponseTemplate::new(200);
                    let r = if key.starts_with("manifests/") {
                        r.insert_header("docker-content-digest", sha(data).to_string().as_str())
                            .insert_header("content-type", OCI_MANIFEST)
                    } else {
                        r
                    };
                    r.set_body_bytes(data.clone())
                }
                None => ResponseTemplate::new(404),
            },
        }
    }
}

struct Registry {
    server: MockServer,
    store: Store,
    client: Client,
    r: Reference,
}

impl Registry {
    async fn start() -> Self {
        let server = MockServer::start().await;
        let store = Store::default();
        let s = store.clone();
        Mock::given(any())
            .respond_with(move |q: &Request| s.answer(q))
            .mount(&server)
            .await;
        let host = server.uri().trim_start_matches("http://").to_owned();
        let client = Client::new(ClientOptions {
            plain_http: vec![host.clone()],
            proxy: ProxyConfig::Direct,
            max_attempts: 1,
            ..ClientOptions::default()
        })
        .unwrap();
        let r = Reference::new(&host, REPO).unwrap().with_tag("1").unwrap();
        Self {
            server,
            store,
            client,
            r,
        }
    }

    /// Requests so far that changed the registry.
    async fn writes(&self) -> usize {
        let all = self.server.received_requests().await.unwrap();
        all.iter()
            .filter(|q| !matches!(q.method.as_str(), "GET" | "HEAD"))
            .count()
    }

    /// Serve a file whose recorded name is `title`.
    fn serve_titled(&self, title: &str, data: &[u8]) {
        let d = sha(data);
        self.store.set(&format!("blobs/{d}"), data);
        let config = sha(b"{}");
        let title = serde_json::Value::from(title);
        let m = format!(
            r#"{{"schemaVersion":2,"config":{{"mediaType":"x","digest":"{config}","size":2}},"layers":[{{"mediaType":"{FILE_LAYER}","digest":"{d}","size":{},"annotations":{{"org.opencontainers.image.title":{title}}}}}]}}"#,
            data.len()
        );
        self.store.set("manifests/1", m.as_bytes());
    }
}

fn sha(data: &[u8]) -> Digest {
    Digest::compute(Algorithm::Sha256, data)
}

fn names(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect()
}

#[tokio::test]
async fn round_trip_and_unchanged_push() {
    let reg = Registry::start().await;
    let (src, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = src.path().join("bios.bin");
    let data: Vec<u8> = (0..3_000_000u32).map(|i| i.to_le_bytes()[1]).collect();
    std::fs::write(&file, &data).unwrap();

    let p = reg
        .client
        .push_file(&reg.r, &file, Some("bios.bin"))
        .await
        .unwrap();
    assert_eq!((p.size, &p.file_digest), (3_000_000, &sha(&data)));
    assert!(!p.up_to_date);
    let writes = reg.writes().await;
    let m = reg.client.get_manifest(&reg.r).await.unwrap();
    assert_eq!(m.digest, p.digest);
    let ManifestKind::Image(i) = m.parse().unwrap() else {
        panic!("not an image manifest");
    };
    assert_eq!(i.artifact_type.as_deref(), Some(FILE_ARTIFACT));

    // The same file again: nothing is sent.
    let again = reg
        .client
        .push_file(&reg.r, &file, Some("bios.bin"))
        .await
        .unwrap();
    assert!(again.up_to_date);
    assert_eq!(again.digest, p.digest);
    assert_eq!(reg.writes().await, writes);

    // By tag into a directory, by digest to a path.
    let got = reg
        .client
        .pull_file(&reg.r, out.path(), false)
        .await
        .unwrap();
    assert_eq!(got.path, out.path().join("bios.bin"));
    assert_eq!((&got.digest, got.size), (&p.digest, p.size));
    assert_eq!(std::fs::read(&got.path).unwrap(), data);
    let mode = std::fs::metadata(&got.path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let pinned = reg.r.repo_only().with_digest(p.digest);
    let to = out.path().join("sub/named");
    reg.client.pull_file(&pinned, &to, false).await.unwrap();
    assert_eq!(std::fs::read(&to).unwrap(), data);

    // A hidden name is not recorded.
    let hidden = reg.r.repo_only().with_tag("2").unwrap();
    reg.client
        .push_file(&hidden, &file, Some(".env"))
        .await
        .unwrap();
    let err = reg.client.pull_file(&hidden, out.path(), false).await;
    assert!(matches!(err, Err(OciError::FileName { .. })), "{err:?}");

    // A changed file replaces the tag.
    std::fs::write(&file, b"v2").unwrap();
    let v2 = reg
        .client
        .push_file(&reg.r, &file, Some("bios.bin"))
        .await
        .unwrap();
    assert!(!v2.up_to_date);
    let err = reg
        .client
        .push_file(&reg.r, src.path(), None)
        .await
        .unwrap_err();
    assert!(matches!(err, OciError::Io { .. }), "{err:?}");
}

#[tokio::test]
async fn an_existing_file_is_only_replaced_with_force() {
    let reg = Registry::start().await;
    reg.serve_titled("f", b"new");
    let d = tempfile::tempdir().unwrap();
    let (f, victim) = (d.path().join("f"), d.path().join("victim"));
    std::fs::write(&f, b"old").unwrap();
    for dest in [d.path(), &f] {
        let err = reg.client.pull_file(&reg.r, dest, false).await.unwrap_err();
        assert!(matches!(err, OciError::FileExists { .. }), "{err:?}");
    }
    assert_eq!(std::fs::read(&f).unwrap(), b"old");
    reg.client.pull_file(&reg.r, &f, true).await.unwrap();
    assert_eq!(std::fs::read(&f).unwrap(), b"new");

    // A symlink is a file in the way too, and replaced, not followed.
    std::fs::remove_file(&f).unwrap();
    std::os::unix::fs::symlink(&victim, &f).unwrap();
    let err = reg.client.pull_file(&reg.r, &f, false).await.unwrap_err();
    assert!(matches!(err, OciError::FileExists { .. }), "{err:?}");
    reg.client.pull_file(&reg.r, &f, true).await.unwrap();
    assert!(!victim.exists() && !f.is_symlink());

    // `dir/` asks for a directory: it is neither created nor taken for a file.
    // Refused before the download: the content is gone.
    let content = format!("blobs/{}", sha(b"new"));
    reg.store.0.lock().unwrap().remove(&content);
    for dir in ["new/", "f/"] {
        let dest = d.path().join(dir);
        let err = reg.client.pull_file(&reg.r, &dest, true).await.unwrap_err();
        assert!(matches!(err, OciError::Io { .. }), "{err:?}");
        assert_eq!(names(d.path()), ["f"]);
    }

    // A directory with the recorded name stays.
    std::fs::remove_file(&f).unwrap();
    std::fs::create_dir(&f).unwrap();
    let err = reg
        .client
        .pull_file(&reg.r, d.path(), true)
        .await
        .unwrap_err();
    assert!(matches!(err, OciError::FileExists { .. }), "{err:?}");
    assert_eq!(names(d.path()), ["f"]);
}

#[tokio::test]
async fn a_tampered_file_never_appears() {
    let reg = Registry::start().await;
    reg.serve_titled("f", b"expected");
    let d = tempfile::tempdir().unwrap();
    let blob = format!("blobs/{}", sha(b"expected"));
    reg.store.set(&blob, b"tampered");
    let err = reg
        .client
        .pull_file(&reg.r, d.path(), false)
        .await
        .unwrap_err();
    assert!(matches!(err, OciError::DigestMismatch { .. }), "{err:?}");
    reg.store.set(&blob, b"expected and more");
    let err = reg
        .client
        .pull_file(&reg.r, d.path(), false)
        .await
        .unwrap_err();
    assert!(matches!(err, OciError::SizeMismatch { .. }), "{err:?}");
    assert!(names(d.path()).is_empty(), "{:?}", names(d.path()));
}

#[tokio::test]
async fn a_hostile_name_is_not_used_as_a_path() {
    let reg = Registry::start().await;
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("in");
    std::fs::create_dir(&dir).unwrap();
    let absolute = d.path().join("abs").display().to_string();
    for title in ["../up", &absolute, "..", "", ".profile", "a/b", "a\u{1b}c"] {
        reg.serve_titled(title, b"x");
        let err = reg.client.pull_file(&reg.r, &dir, true).await.unwrap_err();
        assert!(matches!(err, OciError::FileName { .. }), "{title:?}: {err}");
        assert!(!err.to_string().contains('\u{1b}'));
        assert!(names(&dir).is_empty());
        assert_eq!(names(d.path()), ["in"]);
    }
    // With a destination of one's own the name does not matter.
    reg.client
        .pull_file(&reg.r, &dir.join("mine"), false)
        .await
        .unwrap();
    assert_eq!(names(&dir), ["mine"]);
}

#[tokio::test]
async fn a_file_changed_while_it_is_pushed_is_named() {
    let reg = Registry::start().await;
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("log");
    for change in ["other", "longer than before"] {
        std::fs::write(&file, "first").unwrap();
        let path = file.clone();
        // Hashed already when the upload starts.
        Mock::given(method("POST"))
            .respond_with(move |q: &Request| {
                std::thread::sleep(std::time::Duration::from_millis(20));
                std::fs::write(&path, change).unwrap();
                ResponseTemplate::new(202).insert_header("location", q.url.path())
            })
            .with_priority(1)
            .up_to_n_times(2)
            .mount(&reg.server)
            .await;
        let err = reg.client.push_file(&reg.r, &file, None).await.unwrap_err();
        assert!(matches!(err, OciError::FileChanged { .. }), "{err:?}");
    }
}

#[tokio::test]
async fn an_artifact_of_several_files_is_refused() {
    let reg = Registry::start().await;
    let layer = format!(
        r#"{{"mediaType":"{FILE_LAYER}","digest":"{}","size":1}}"#,
        sha(b"x")
    );
    let m = format!(
        r#"{{"schemaVersion":2,"config":{{"mediaType":"x","digest":"{}","size":2}},"layers":[{layer},{layer}]}}"#,
        sha(b"{}")
    );
    reg.store.set("manifests/1", m.as_bytes());
    let d = tempfile::tempdir().unwrap();
    let err = reg
        .client
        .pull_file(&reg.r, d.path(), false)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("has 2 layers"), "{err}");
}

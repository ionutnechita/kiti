// SPDX-License-Identifier: Apache-2.0
//! Downloader and cache behavior against a local HTTP server.

use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use kiti_artifact::{
    Algorithm, ArtifactError, Cache, Digest, Downloader, DownloaderOptions, FetchOutcome,
};
use url::Url;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const BODY: &[u8] = b"kiti artifact payload";

fn digest(data: &[u8]) -> Digest {
    Digest::compute(Algorithm::Sha256, data)
}

fn fast(opts: DownloaderOptions) -> Downloader {
    Downloader::new(DownloaderOptions {
        initial_backoff: Duration::from_millis(5),
        max_backoff: Duration::from_millis(20),
        ..opts
    })
    .unwrap()
}

fn url(server: &MockServer, p: &str) -> Url {
    format!("{}{p}", server.uri()).parse().unwrap()
}

fn only_entry(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

#[tokio::test]
async fn downloads_and_verifies() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/a"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(BODY))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("sub/a.bin");
    let seen = Arc::new(AtomicU64::new(0));
    let seen2 = Arc::clone(&seen);
    let dl = fast(DownloaderOptions {
        progress: Some(Arc::new(move |done, _total| {
            seen2.store(done, Ordering::SeqCst);
        })),
        ..DownloaderOptions::default()
    });

    let out = dl
        .fetch(&url(&server, "/a"), &digest(BODY), &dest)
        .await
        .unwrap();
    assert_eq!(
        out,
        FetchOutcome::Downloaded {
            bytes: BODY.len() as u64
        }
    );
    assert_eq!(std::fs::read(&dest).unwrap(), BODY);
    assert_eq!(seen.load(Ordering::SeqCst), BODY.len() as u64);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644);
    }
    assert_eq!(
        only_entry(&dir.path().join("sub")),
        vec!["a.bin".to_owned()]
    );

    // Second fetch: already present, no request (expect(1) above).
    let out = dl
        .fetch(&url(&server, "/a"), &digest(BODY), &dest)
        .await
        .unwrap();
    assert_eq!(out, FetchOutcome::AlreadyPresent);
}

#[tokio::test]
async fn mismatch_leaves_nothing() {
    let server = MockServer::start().await;
    Mock::given(path("/a"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"tampered".as_slice()))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("a.bin");
    let err = fast(DownloaderOptions::default())
        .fetch(&url(&server, "/a"), &digest(BODY), &dest)
        .await
        .unwrap_err();
    match &err {
        ArtifactError::DigestMismatch {
            expected, actual, ..
        } => {
            assert_eq!(*expected, digest(BODY).to_string());
            assert_eq!(*actual, digest(b"tampered").to_string());
        }
        other => panic!("unexpected {other:?}"),
    }
    let left = only_entry(dir.path());
    assert_eq!(left.len(), 0, "no file or temp file may remain: {left:?}");
}

#[tokio::test]
async fn not_found_is_not_retried() {
    let server = MockServer::start().await;
    Mock::given(path("/a"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let err = fast(DownloaderOptions::default())
        .fetch(&url(&server, "/a"), &digest(BODY), &dir.path().join("a"))
        .await
        .unwrap_err();
    assert!(
        matches!(err, ArtifactError::HttpStatus { status: 404, .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn retries_server_errors() {
    let server = MockServer::start().await;
    Mock::given(path("/a"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/a"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/a"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(BODY))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("a");
    let out = fast(DownloaderOptions::default())
        .fetch(&url(&server, "/a"), &digest(BODY), &dest)
        .await
        .unwrap();
    assert!(matches!(out, FetchOutcome::Downloaded { .. }));
    assert_eq!(std::fs::read(&dest).unwrap(), BODY);
}

#[tokio::test]
async fn gives_up_after_max_attempts() {
    let server = MockServer::start().await;
    Mock::given(path("/a"))
        .respond_with(ResponseTemplate::new(500))
        .expect(2)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let err = fast(DownloaderOptions {
        max_attempts: 2,
        ..DownloaderOptions::default()
    })
    .fetch(&url(&server, "/a"), &digest(BODY), &dir.path().join("a"))
    .await
    .unwrap_err();
    assert!(
        matches!(err, ArtifactError::HttpStatus { status: 500, .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn enforces_size_limit() {
    let server = MockServer::start().await;
    Mock::given(path("/a"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(BODY))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let err = fast(DownloaderOptions {
        max_size: Some(4),
        ..DownloaderOptions::default()
    })
    .fetch(&url(&server, "/a"), &digest(BODY), &dir.path().join("a"))
    .await
    .unwrap_err();
    assert!(
        matches!(err, ArtifactError::TooLarge { limit: 4, .. }),
        "{err:?}"
    );
    let left = only_entry(dir.path());
    assert_eq!(left.len(), 0, "{left:?}");
}

#[tokio::test]
async fn deadline_applies() {
    let server = MockServer::start().await;
    Mock::given(path("/a"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(BODY)
                .set_delay(Duration::from_secs(5)),
        )
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let err = fast(DownloaderOptions {
        deadline: Some(Duration::from_millis(100)),
        ..DownloaderOptions::default()
    })
    .fetch(&url(&server, "/a"), &digest(BODY), &dir.path().join("a"))
    .await
    .unwrap_err();
    assert!(matches!(err, ArtifactError::Deadline { .. }), "{err:?}");
}

#[tokio::test]
async fn credentials_are_redacted() {
    let server = MockServer::start().await;
    Mock::given(path("/a"))
        .respond_with(ResponseTemplate::new(403))
        .mount(&server)
        .await;
    let mut u = url(&server, "/a?token=hunter2");
    u.set_username("alice").unwrap();
    u.set_password(Some("s3cr3t")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let err = fast(DownloaderOptions::default())
        .fetch(&u, &digest(BODY), &dir.path().join("a"))
        .await
        .unwrap_err();
    for shown in [err.to_string(), format!("{err:?}")] {
        assert!(
            !shown.contains("s3cr3t") && !shown.contains("hunter2"),
            "{shown}"
        );
        assert!(!shown.contains("alice"), "{shown}");
    }
    assert!(err.to_string().contains("403"));

    // Transport errors (connection refused) are redacted too.
    let mut dead: Url = "http://127.0.0.1:1/x?sig=hunter2".parse().unwrap();
    dead.set_password(Some("s3cr3t")).unwrap();
    dead.set_username("alice").unwrap();
    let err = fast(DownloaderOptions {
        max_attempts: 1,
        ..DownloaderOptions::default()
    })
    .fetch(&dead, &digest(BODY), &dir.path().join("b"))
    .await
    .unwrap_err();
    let mut chain = format!("{err:?}");
    let mut src: Option<&dyn std::error::Error> = Some(&err);
    while let Some(e) = src {
        let _ = write!(chain, " | {e}");
        src = e.source();
    }
    assert!(
        !chain.contains("s3cr3t") && !chain.contains("hunter2"),
        "{chain}"
    );
}

#[tokio::test]
async fn file_urls_work() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src.bin");
    std::fs::write(&src, BODY).unwrap();
    let dest = dir.path().join("out/dest.bin");
    let dl = fast(DownloaderOptions::default());
    let u = Url::from_file_path(&src).unwrap();
    let out = dl.fetch(&u, &digest(BODY), &dest).await.unwrap();
    assert!(matches!(out, FetchOutcome::Downloaded { .. }));
    assert_eq!(std::fs::read(&dest).unwrap(), BODY);

    let err = dl
        .fetch(&u, &digest(b"other"), &dir.path().join("x"))
        .await
        .unwrap_err();
    assert!(matches!(err, ArtifactError::DigestMismatch { .. }));
}

#[tokio::test]
async fn unsupported_scheme() {
    let dir = tempfile::tempdir().unwrap();
    let err = fast(DownloaderOptions::default())
        .fetch(
            &"ftp://example.com/a".parse().unwrap(),
            &digest(BODY),
            &dir.path().join("a"),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ArtifactError::UnsupportedUrl { .. }));
}

#[test]
fn bad_ca_bundle_is_rejected() {
    let err = Downloader::new(DownloaderOptions {
        extra_ca_pem: Some(b"not a pem".to_vec()),
        ..DownloaderOptions::default()
    })
    .unwrap_err();
    assert!(
        matches!(err, ArtifactError::InvalidCaBundle { .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn cache_reuses_entries() {
    let server = MockServer::start().await;
    Mock::given(path("/a"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(BODY))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = kiti_core::Workspace::new(dir.path());
    let cache = Cache::new(ws.cache_dir());
    let dl = fast(DownloaderOptions::default());
    let d = digest(BODY);
    let u = url(&server, "/a");

    let first = cache.get_or_fetch(&dl, &u, &d).await.unwrap();
    // Concurrent hits on a present entry never re-download (expect(1)).
    let (a, b) = tokio::join!(
        cache.get_or_fetch(&dl, &u, &d),
        cache.get_or_fetch(&dl, &u, &d)
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a, b);
    assert_eq!(a, first);
    assert_eq!(a, ws.cache_dir().join("sha256").join(d.hex()));
    assert_eq!(std::fs::read(&a).unwrap(), BODY);
}

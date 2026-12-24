// SPDX-License-Identifier: Apache-2.0
//! `pin_chart` against a local Helm repository served over HTTP.

use std::sync::Arc;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

/// A chart archive `demo-<version>.tgz` built with `tar`.
fn chart_tgz(version: &str) -> Vec<u8> {
    let d = tempfile::tempdir().unwrap();
    let c = d.path().join("demo");
    std::fs::create_dir_all(c.join("templates")).unwrap();
    std::fs::write(
        c.join("Chart.yaml"),
        format!("apiVersion: v2\nname: demo\nversion: {version}\ndescription: Demo chart\n"),
    )
    .unwrap();
    std::fs::write(c.join("values.yaml"), "a: 1\n").unwrap();
    std::fs::write(c.join("templates/cm.yaml"), "kind: ConfigMap\n").unwrap();
    let out = d.path().join("demo.tgz");
    let ok = std::process::Command::new("tar")
        .arg("-czf")
        .arg(&out)
        .arg("-C")
        .arg(d.path())
        .arg("demo")
        .status()
        .unwrap();
    assert!(ok.success());
    std::fs::read(out).unwrap()
}

/// Serve `files` (path -> body) until the test ends; returns the base URL.
async fn serve(files: Vec<(String, Vec<u8>)>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let files = Arc::new(files);
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let files = files.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = s.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let (status, body) = match files.iter().find(|(p, _)| *p == path) {
                    Some((_, b)) => ("200 OK", b.clone()),
                    None => ("404 Not Found", Vec::new()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                s.write_all(head.as_bytes()).await.unwrap();
                s.write_all(&body).await.unwrap();
            });
        }
    });
    format!("http://{addr}/repo")
}

#[tokio::test]
async fn pins_a_chart_from_an_index() {
    let tgz = chart_tgz("1.2.0");
    let sha = kiti_artifact::Digest::compute(kiti_artifact::Algorithm::Sha256, &tgz).to_string();
    let index = format!(
        "apiVersion: v1\nentries:\n  demo:\n    - version: 1.2.0\n      urls: [demo-1.2.0.tgz]\n      digest: {}\n    - version: 1.1.0\n      urls: [demo-1.1.0.tgz]\n      digest: {}\n",
        sha.trim_start_matches("sha256:"),
        "0".repeat(64),
    );
    let base = serve(vec![
        ("/repo/index.yaml".into(), index.into_bytes()),
        ("/repo/demo-1.2.0.tgz".into(), tgz),
        ("/repo/demo-1.1.0.tgz".into(), chart_tgz("1.1.0")),
    ])
    .await;

    let p = kiti_service::pin_chart(&base, "demo", "1.2.0")
        .await
        .unwrap();
    assert_eq!(p.digest, sha);
    assert_eq!(p.url.as_str(), format!("{base}/demo-1.2.0.tgz"));
    assert_eq!(p.description.as_deref(), Some("Demo chart"));
    assert!(p.catalog_entry().contains(&format!("digest: {sha}")));

    // The index's digest must match what was downloaded.
    let e = kiti_service::pin_chart(&base, "demo", "1.1.0")
        .await
        .unwrap_err();
    assert!(e.to_string().contains("differs"), "{e}");
    let e = kiti_service::pin_chart(&base, "demo", "3.0.0")
        .await
        .unwrap_err();
    assert!(e.to_string().contains("no version"), "{e}");
}

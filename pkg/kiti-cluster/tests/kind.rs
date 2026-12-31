// SPDX-License-Identifier: Apache-2.0
//! `provider: kind` without a cluster.

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpListener;
use std::sync::mpsc;

/// A workspace without the `kind` binary downloads it to remove a cluster.
#[tokio::test]
async fn remove_downloads_kind_through_the_kits_proxy() {
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = proxy.local_addr().unwrap().port();
    let (seen, requests) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in proxy.incoming() {
            let mut stream = stream.unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            let _ = seen.send(line);
            let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
        }
    });
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("kit.yaml");
    std::fs::write(
        &p,
        format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: k}}\nspec:\n  \
             cluster: {{provider: kind}}\n  \
             host: {{proxy: {{https: \"http://127.0.0.1:{port}\"}}}}\n"
        ),
    )
    .unwrap();
    let loaded = kiti_config::Loader::new().load(&p).unwrap();

    let res = kiti_cluster::remove(&loaded, &[], kiti_cluster::Options::default()).await;
    assert!(res.is_err(), "the proxy refuses the download");
    let request = requests.try_recv().expect("the proxy was not asked");
    assert!(request.starts_with("CONNECT github.com:443"), "{request}");
}

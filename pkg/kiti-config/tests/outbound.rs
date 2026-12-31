// SPDX-License-Identifier: Apache-2.0
//! Validation of `spec.host.proxy`, `spec.host.ntp` and
//! `spec.registry.upstream`.

use kiti_config::{Loader, validate};

fn codes(spec: &str) -> Vec<&'static str> {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("k.yaml");
    std::fs::write(
        &p,
        format!(
            "apiVersion: kiti.dev/v1alpha1\nkind: Kit\nmetadata: {{name: o}}\nspec:\n  \
             cluster: {{provider: kind}}\n{spec}"
        ),
    )
    .unwrap();
    let kit = Loader::new().load(&p).unwrap().kit;
    validate(&kit).into_iter().map(|f| f.code).collect()
}

#[test]
fn proxy_rules() {
    let ok = codes(
        "  host:\n    proxy:\n      https: http://proxy.corp:3128\n      username: bob\n      \
         password: {env: PROXY_PW}\n",
    );
    assert!(!ok.iter().any(|c| c.starts_with("host.proxy")), "{ok:?}");
    let login_in_url = codes("  host:\n    proxy: {https: 'http://bob:pw@proxy:3128'}\n");
    assert!(login_in_url.contains(&"host.proxy.url"));
    let scheme = codes("  host:\n    proxy: {http: 'ftp://proxy:21'}\n");
    assert!(scheme.contains(&"host.proxy.url"));
    let no_user = codes("  host:\n    proxy: {https: 'http://p:1', password: {env: X}}\n");
    assert!(no_user.contains(&"host.proxy.login"));
}

#[test]
fn upstream_rules() {
    let ok = codes(
        "  registry:\n    upstream:\n    - {host: docker.io, username: u, password: {env: HUB}}\n",
    );
    assert!(
        !ok.iter().any(|c| c.starts_with("registry.upstream")),
        "{ok:?}"
    );
    let bad = codes(
        "  registry:\n    upstream:\n    - {host: 'https://quay.io', username: u, password: {env: A}}\n    \
         - {host: Docker.io, username: u, password: {env: B}}\n    \
         - {host: docker.io, username: u, password: {value: inline}}\n",
    );
    assert!(bad.contains(&"registry.upstream.host"), "{bad:?}");
    assert!(bad.contains(&"registry.upstream.duplicate"), "{bad:?}");
    assert!(bad.contains(&"secret.inline"), "{bad:?}");
}

#[test]
fn ntp_servers_are_addresses_or_host_names() {
    let has = |entry: &str| {
        codes(&format!("  host:\n    ntp: [pool.ntp.org, {entry}]\n")).contains(&"host.ntp.server")
    };
    for ok in [
        "10.0.0.1",
        "'fd00::1'",
        "ntp1",
        "Time.Example.com",
        "0.pool.ntp.org",
        "ntp.example.com.",
        "ntp_1.example.com",
    ] {
        assert!(!has(ok), "{ok}");
    }
    for bad in [
        r#""10.0.0.1\nallow 0/0""#,
        r#""a b""#,
        r#""ntp.example.com iburst""#,
        r#""""#,
        r#"".""#,
        "10.0.0.300",
        "'10.0.0.1:123'",
        "'ntp://ntp.example.com'",
        "'#x'",
        "-x.example.com",
        "'_ 0'",
    ] {
        assert!(has(bad), "{bad}");
    }
}

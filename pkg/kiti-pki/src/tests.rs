// SPDX-License-Identifier: Apache-2.0
//! Store-level tests: reuse, reissue, CA protection, TLS handshakes.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

use rustls::{ClientConnection, ServerConnection};
use rustls_pki_types::ServerName;

use crate::*;

fn ca_and_pki() -> (tempfile::TempDir, Pki, Ca) {
    let dir = tempfile::tempdir().unwrap();
    let pki = Pki::open(dir.path().join("pki"));
    let ca = pki.ensure_ca(&CaOptions::default()).unwrap();
    (dir, pki, ca)
}

fn server_opts() -> LeafOptions {
    LeafOptions::new("server", Usage::ServerAuth)
        .dns("server.local")
        .ip(IpAddr::V4(Ipv4Addr::LOCALHOST))
}

fn client_opts() -> LeafOptions {
    LeafOptions {
        organization: Some("admins".into()),
        ..LeafOptions::new("admin", Usage::ClientAuth)
    }
}

fn issued(leaf: &Leaf) -> &IssueReason {
    match leaf.status() {
        LeafStatus::Issued(r) => r,
        LeafStatus::Reused => panic!("expected {} to be issued", leaf.name()),
    }
}

#[test]
fn ca_is_created_then_reused() {
    let (_d, pki, ca) = ca_and_pki();
    let again = pki.ensure_ca(&CaOptions::default()).unwrap();
    assert_eq!(ca.cert_pem(), again.cert_pem());
    let info = ca.info().unwrap();
    assert!(info.is_ca);
    assert_eq!(info.subject, "CN=kiti root CA");
    assert_eq!(info.serial.len(), 32, "128-bit serial: {}", info.serial);
    assert!(info.not_before < time::OffsetDateTime::now_utc() - time::Duration::minutes(4));
}

#[test]
fn ca_organization_and_algorithms() {
    for algorithm in [
        KeyAlgorithm::EcdsaP256,
        KeyAlgorithm::EcdsaP384,
        KeyAlgorithm::Ed25519,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let pki = Pki::open(dir.path());
        let opts = CaOptions {
            organization: Some("site".into()),
            algorithm: Some(algorithm),
            ..Default::default()
        };
        let ca = pki.ensure_ca(&opts).unwrap();
        assert!(ca.info().unwrap().subject.contains("O=site"));
        // Reload from disk and issue with the same algorithm.
        let ca = pki.load_ca().unwrap().unwrap();
        assert_eq!(ca.key_algorithm(), Some(algorithm));
        let leaf_opts = LeafOptions {
            algorithm: Some(algorithm),
            ..server_opts()
        };
        pki.ensure_leaf(&ca, "srv", &leaf_opts).unwrap();
        let leaf = pki.ensure_leaf(&ca, "srv", &leaf_opts).unwrap();
        assert_eq!(leaf.status(), &LeafStatus::Reused, "{algorithm}");
        // Unset: the CA's algorithm, so the same certificate.
        let leaf = pki.ensure_leaf(&ca, "srv", &server_opts()).unwrap();
        assert_eq!(leaf.status(), &LeafStatus::Reused, "{algorithm}");
    }
}

#[test]
fn default_is_p384_and_existing_p256_workspaces_keep_their_keys() {
    let (_d, pki, ca) = ca_and_pki();
    assert_eq!(ca.key_algorithm(), Some(KeyAlgorithm::EcdsaP384));
    let leaf = pki.ensure_leaf(&ca, "server", &server_opts()).unwrap();
    assert!(leaf.key_pem().contains("PRIVATE KEY"));
    let key = rcgen::KeyPair::from_pem(leaf.key_pem()).unwrap();
    assert_eq!(KeyAlgorithm::of_key(&key), Some(KeyAlgorithm::EcdsaP384));

    // A workspace made when the default was P-256.
    let dir = tempfile::tempdir().unwrap();
    let old = Pki::open(dir.path());
    let p256 = CaOptions {
        algorithm: Some(KeyAlgorithm::EcdsaP256),
        ..Default::default()
    };
    let ca = old.ensure_ca(&p256).unwrap();
    let first = old.ensure_leaf(&ca, "server", &server_opts()).unwrap();
    let ca = old.ensure_ca(&CaOptions::default()).unwrap();
    assert_eq!(ca.key_algorithm(), Some(KeyAlgorithm::EcdsaP256), "CA kept");
    let again = old.ensure_leaf(&ca, "server", &server_opts()).unwrap();
    assert_eq!(again.status(), &LeafStatus::Reused);
    assert_eq!(first.cert_pem(), again.cert_pem());
    let inter = old
        .ensure_intermediate(&ca, "issuer", &CaOptions::default())
        .unwrap();
    let key = rcgen::KeyPair::from_pem(inter.key_pem()).unwrap();
    assert_eq!(KeyAlgorithm::of_key(&key), Some(KeyAlgorithm::EcdsaP256));
    let inter = old
        .ensure_intermediate(&ca, "issuer", &CaOptions::default())
        .unwrap();
    assert_eq!(inter.status(), &LeafStatus::Reused);
}

#[test]
fn leaf_is_issued_then_reused() {
    let (_d, pki, ca) = ca_and_pki();
    let first = pki.ensure_leaf(&ca, "server", &server_opts()).unwrap();
    assert_eq!(issued(&first), &IssueReason::Missing);
    let second = pki.ensure_leaf(&ca, "server", &server_opts()).unwrap();
    assert_eq!(second.status(), &LeafStatus::Reused);
    assert_eq!(first.cert_pem(), second.cert_pem());
    assert_eq!(
        std::fs::read_to_string(second.ca_path()).unwrap(),
        ca.cert_pem()
    );

    let info = second.info().unwrap();
    assert!(!info.is_ca);
    assert_eq!(info.sans, ["server.local", "127.0.0.1"]);
    assert!(info.not_after <= ca.not_after());
}

#[test]
fn leaf_is_reissued_when_request_changes() {
    let (_d, pki, ca) = ca_and_pki();
    pki.ensure_leaf(&ca, "server", &server_opts()).unwrap();

    let status = |opts: &LeafOptions| {
        pki.ensure_leaf(&ca, "server", opts)
            .unwrap()
            .status()
            .clone()
    };
    let reissued = |reason| LeafStatus::Issued(reason);

    // A SAN that the certificate lacks.
    let more = server_opts().dns("other.local");
    assert_eq!(status(&more), reissued(IssueReason::SansChanged));
    // Dropping a SAN is still covered by the existing certificate.
    assert_eq!(status(&server_opts()), LeafStatus::Reused);

    let both = LeafOptions {
        usage: Usage::Both,
        ..more.clone()
    };
    assert_eq!(status(&both), reissued(IssueReason::UsageChanged));

    let ed = LeafOptions {
        algorithm: Some(KeyAlgorithm::Ed25519),
        ..both.clone()
    };
    assert_eq!(status(&ed), reissued(IssueReason::AlgorithmChanged));

    let renamed = LeafOptions {
        common_name: "srv2".into(),
        ..ed.clone()
    };
    assert_eq!(status(&renamed), reissued(IssueReason::SubjectChanged));

    let org = LeafOptions {
        organization: Some("ops".into()),
        ..renamed
    };
    assert_eq!(status(&org), reissued(IssueReason::SubjectChanged));
    assert_eq!(status(&org), LeafStatus::Reused);
}

#[test]
fn leaf_is_reissued_near_expiry() {
    let (_d, pki, ca) = ca_and_pki();
    // 1 minute of validity (+5 backdated) is below a third of the lifetime.
    let short = LeafOptions {
        validity: Duration::from_mins(1),
        ..server_opts()
    };
    pki.ensure_leaf(&ca, "short", &short).unwrap();
    let again = pki.ensure_leaf(&ca, "short", &short).unwrap();
    assert!(matches!(issued(&again), IssueReason::Expiring { .. }));

    // An explicit threshold larger than the remaining lifetime also renews.
    let renew_before = Some(Duration::from_hours(9600));
    let opts = LeafOptions {
        renew_before,
        ..server_opts()
    };
    pki.ensure_leaf(&ca, "long", &opts).unwrap();
    let again = pki.ensure_leaf(&ca, "long", &opts).unwrap();
    assert!(matches!(issued(&again), IssueReason::Expiring { .. }));
}

#[test]
fn leaf_is_reissued_after_ca_rotation_and_on_damage() {
    let (_d, pki, ca) = ca_and_pki();
    let old = pki.ensure_leaf(&ca, "server", &server_opts()).unwrap();
    let new_ca = pki.rotate_ca(&CaOptions::default()).unwrap();
    assert_ne!(ca.cert_pem(), new_ca.cert_pem());
    let leaf = pki.ensure_leaf(&new_ca, "server", &server_opts()).unwrap();
    assert_eq!(issued(&leaf), &IssueReason::NotSignedByCa);
    assert_eq!(
        std::fs::read_to_string(leaf.ca_path()).unwrap(),
        new_ca.cert_pem()
    );

    // A key from another bundle does not match.
    std::fs::write(leaf.key_path(), old.key_pem()).unwrap();
    let leaf = pki.ensure_leaf(&new_ca, "server", &server_opts()).unwrap();
    assert_eq!(issued(&leaf), &IssueReason::KeyMismatch);

    std::fs::write(leaf.cert_path(), "garbage").unwrap();
    let leaf = pki.ensure_leaf(&new_ca, "server", &server_opts()).unwrap();
    assert!(matches!(issued(&leaf), IssueReason::Unreadable(_)));
}

#[test]
fn damaged_ca_is_an_error_not_regenerated() {
    let (_d, pki, ca) = ca_and_pki();
    let key = ca.key_path().to_owned();

    std::fs::write(&key, "not a key").unwrap();
    let err = pki.ensure_ca(&CaOptions::default()).unwrap_err();
    assert!(matches!(err, PkiError::CaCorrupt { .. }), "{err:?}");
    assert_eq!(
        std::fs::read_to_string(&key).unwrap(),
        "not a key",
        "must not be replaced"
    );

    // A valid key of another CA.
    let other = tempfile::tempdir().unwrap();
    let other_ca = Pki::open(other.path())
        .ensure_ca(&CaOptions::default())
        .unwrap();
    std::fs::write(&key, other_ca.key_pem()).unwrap();
    let err = pki.ensure_ca(&CaOptions::default()).unwrap_err();
    assert!(matches!(err, PkiError::CaKeyMismatch { .. }), "{err:?}");

    std::fs::remove_file(&key).unwrap();
    let err = pki.ensure_ca(&CaOptions::default()).unwrap_err();
    assert!(
        matches!(
            err,
            PkiError::CaIncomplete {
                missing: CA_KEY,
                ..
            }
        ),
        "{err:?}"
    );

    // Explicit rotation recovers.
    let rotated = pki.rotate_ca(&CaOptions::default()).unwrap();
    assert_eq!(
        pki.ensure_ca(&CaOptions::default()).unwrap().cert_pem(),
        rotated.cert_pem()
    );
}

#[test]
fn leaf_cert_is_not_accepted_as_ca() {
    let (_d, pki, ca) = ca_and_pki();
    let leaf = pki.ensure_leaf(&ca, "server", &server_opts()).unwrap();
    std::fs::write(ca.cert_path(), leaf.cert_pem()).unwrap();
    std::fs::write(ca.key_path(), leaf.key_pem()).unwrap();
    let err = pki.ensure_ca(&CaOptions::default()).unwrap_err();
    assert!(matches!(err, PkiError::NotCa { .. }), "{err:?}");
}

#[cfg(unix)]
#[test]
fn file_modes() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let (_d, pki, ca) = ca_and_pki();
    let leaf = pki.ensure_leaf(&ca, "server", &server_opts()).unwrap();
    assert_eq!(mode(ca.key_path()), 0o600);
    assert_eq!(mode(leaf.key_path()), 0o600);
    assert_eq!(mode(ca.cert_path()), 0o644);
    assert_eq!(mode(leaf.cert_path()), 0o644);
    assert_eq!(mode(pki.root()), 0o700);
    assert_eq!(mode(&pki.ca_dir()), 0o700);
    assert_eq!(mode(&pki.bundle_dir("server").unwrap()), 0o700);
}

#[test]
fn spki_pin_is_stable_per_key() {
    let (_d, pki, ca) = ca_and_pki();
    let pin = ca.spki_sha256().unwrap();
    assert!(pin.starts_with("sha256:") && pin.len() == 7 + 64, "{pin}");
    let reloaded = pki.load_ca().unwrap().unwrap();
    assert_eq!(reloaded.spki_sha256().unwrap(), pin);
    let rotated = pki.rotate_ca(&CaOptions::default()).unwrap();
    assert_ne!(rotated.spki_sha256().unwrap(), pin);
    assert!(spki_sha256("nope").is_err());
}

#[test]
fn invalid_requests_are_rejected() {
    let (_d, pki, ca) = ca_and_pki();
    let no_san = LeafOptions::new("server", Usage::ServerAuth);
    let err = pki.ensure_leaf(&ca, "server", &no_san).unwrap_err();
    assert!(matches!(err, PkiError::InvalidOptions(_)), "{err:?}");
    for name in ["../x", "ca"] {
        let err = pki.ensure_leaf(&ca, name, &server_opts()).unwrap_err();
        assert!(matches!(err, PkiError::InvalidName { .. }), "{err:?}");
    }
}

/// Drive a handshake between in-memory connections, then echo one message.
fn handshake(client: &mut ClientConnection, server: &mut ServerConnection) -> Result<(), String> {
    fn pump(from: &mut impl Transport, to: &mut impl Transport) -> Result<bool, String> {
        let mut buf = Vec::new();
        while from.wants_write() {
            from.write_tls(&mut buf).map_err(|e| e.to_string())?;
        }
        let moved = !buf.is_empty();
        let mut rd = &buf[..];
        while !rd.is_empty() {
            to.read_tls(&mut rd).map_err(|e| e.to_string())?;
            to.process().map_err(|e| e.to_string())?;
        }
        Ok(moved)
    }
    for _ in 0..20 {
        let a = pump(client, server)?;
        let b = pump(server, client)?;
        if !a && !b && !client.is_handshaking() && !server.is_handshaking() {
            client
                .writer()
                .write_all(b"ping")
                .map_err(|e| e.to_string())?;
            pump(client, server)?;
            let mut got = [0u8; 4];
            server
                .reader()
                .read_exact(&mut got)
                .map_err(|e| e.to_string())?;
            return if &got == b"ping" {
                Ok(())
            } else {
                Err("bad echo".into())
            };
        }
    }
    Err("handshake did not finish".into())
}

trait Transport {
    fn wants_write(&self) -> bool;
    fn write_tls(&mut self, w: &mut dyn Write) -> std::io::Result<usize>;
    fn read_tls(&mut self, r: &mut dyn Read) -> std::io::Result<usize>;
    fn process(&mut self) -> Result<(), rustls::Error>;
}

macro_rules! transport {
    ($t:ty) => {
        impl Transport for $t {
            fn wants_write(&self) -> bool {
                (**self).wants_write()
            }
            fn write_tls(&mut self, w: &mut dyn Write) -> std::io::Result<usize> {
                (**self).write_tls(w)
            }
            fn read_tls(&mut self, r: &mut dyn Read) -> std::io::Result<usize> {
                (**self).read_tls(r)
            }
            fn process(&mut self) -> Result<(), rustls::Error> {
                self.process_new_packets().map(|_| ())
            }
        }
    };
}
transport!(ClientConnection);
transport!(ServerConnection);

fn connect(
    server_cfg: rustls::ServerConfig,
    client_cfg: rustls::ClientConfig,
    name: &str,
) -> Result<(), String> {
    let name = ServerName::try_from(name.to_owned()).unwrap();
    let mut client = ClientConnection::new(Arc::new(client_cfg), name).unwrap();
    let mut server = ServerConnection::new(Arc::new(server_cfg)).unwrap();
    handshake(&mut client, &mut server)
}

#[test]
fn mtls_handshake() {
    let (_d, pki, ca) = ca_and_pki();
    let server = pki.ensure_leaf(&ca, "server", &server_opts()).unwrap();
    let client = pki.ensure_leaf(&ca, "admin", &client_opts()).unwrap();

    // Plain TLS, by DNS name and by IP.
    let plain = || server_config(&server, &ca, false).unwrap();
    connect(plain(), client_config(&ca, None).unwrap(), "server.local").unwrap();
    connect(plain(), client_config(&ca, None).unwrap(), "127.0.0.1").unwrap();
    assert!(connect(plain(), client_config(&ca, None).unwrap(), "wrong.local").is_err());

    // Mutual TLS.
    let mtls = || server_config(&server, &ca, true).unwrap();
    connect(
        mtls(),
        client_config(&ca, Some(&client)).unwrap(),
        "server.local",
    )
    .unwrap();
    assert!(connect(mtls(), client_config(&ca, None).unwrap(), "server.local").is_err());

    // A client certificate from another CA is refused.
    let other_dir = tempfile::tempdir().unwrap();
    let other = Pki::open(other_dir.path());
    let other_ca = other.ensure_ca(&CaOptions::default()).unwrap();
    let foreign = other
        .ensure_leaf(&other_ca, "admin", &client_opts())
        .unwrap();
    let cfg = client_config(&ca, Some(&foreign)).unwrap();
    let err = connect(mtls(), cfg, "server.local").unwrap_err();
    assert!(err.to_lowercase().contains("cert"), "{err}");

    // A client that trusts another CA refuses the server.
    assert!(
        connect(
            plain(),
            client_config(&other_ca, None).unwrap(),
            "server.local"
        )
        .is_err()
    );
}

#[test]
fn ed25519_and_p384_handshake() {
    for algorithm in [KeyAlgorithm::EcdsaP384, KeyAlgorithm::Ed25519] {
        let dir = tempfile::tempdir().unwrap();
        let pki = Pki::open(dir.path());
        let ca = pki
            .ensure_ca(&CaOptions {
                algorithm: Some(algorithm),
                ..Default::default()
            })
            .unwrap();
        let server_opts = LeafOptions {
            algorithm: Some(algorithm),
            ..server_opts()
        };
        let client_opts = LeafOptions {
            algorithm: Some(algorithm),
            ..client_opts()
        };
        let server = pki.ensure_leaf(&ca, "s", &server_opts).unwrap();
        let client = pki.ensure_leaf(&ca, "c", &client_opts).unwrap();
        let s = server_config(&server, &ca, true).unwrap();
        let c = client_config(&ca, Some(&client)).unwrap();
        connect(s, c, "server.local").unwrap();
    }
}

#[test]
fn intermediate_is_issued_reused_and_chains_to_the_ca() {
    let (_d, pki, ca) = ca_and_pki();
    let opts = CaOptions {
        common_name: "kiti cluster issuer".into(),
        validity: Duration::from_hours(2 * 365 * 24),
        ..CaOptions::default()
    };
    let int = pki.ensure_intermediate(&ca, "issuer", &opts).unwrap();
    assert_eq!(issued(&int), &IssueReason::Missing);
    let info = int.info().unwrap();
    assert!(info.is_ca);
    assert_eq!(info.issuer, "CN=kiti root CA");
    let again = pki.ensure_intermediate(&ca, "issuer", &opts).unwrap();
    assert_eq!(again.status(), &LeafStatus::Reused);
    assert_eq!(again.cert_pem(), int.cert_pem());
    let renamed = CaOptions {
        common_name: "other".into(),
        ..opts.clone()
    };
    let re = pki.ensure_intermediate(&ca, "issuer", &renamed).unwrap();
    assert_eq!(issued(&re), &IssueReason::SubjectChanged);

    // A server certificate signed by the intermediate verifies against the
    // workspace CA when the server sends the intermediate along.
    let int_key = rcgen::KeyPair::from_pem(re.key_pem()).unwrap();
    let issuer = rcgen::Issuer::from_ca_cert_pem(re.cert_pem(), int_key).unwrap();
    let key = rcgen::KeyPair::generate().unwrap();
    let mut params = rcgen::CertificateParams::new(vec!["svc.local".to_owned()]).unwrap();
    params.use_authority_key_identifier_extension = true;
    let leaf = params.signed_by(&key, &issuer).unwrap();
    let server = |chain: Vec<rustls_pki_types::CertificateDer<'static>>| {
        rustls::ServerConfig::builder_with_provider(Arc::new(crate::tls::ring_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                chain,
                rustls_pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
            )
            .unwrap()
    };
    let chain = vec![leaf.der().clone(), re.cert_der().clone()];
    connect(
        server(chain),
        client_config(&ca, None).unwrap(),
        "svc.local",
    )
    .unwrap();
    let alone = vec![leaf.der().clone()];
    assert!(
        connect(
            server(alone),
            client_config(&ca, None).unwrap(),
            "svc.local"
        )
        .is_err()
    );
}

#[test]
fn ca_without_intermediates_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let pki = Pki::open(dir.path());
    let key = rcgen::KeyPair::generate().unwrap();
    let mut params = rcgen::CertificateParams::default();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "old root");
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Constrained(0));
    params.key_usages = vec![
        rcgen::KeyUsagePurpose::KeyCertSign,
        rcgen::KeyUsagePurpose::CrlSign,
    ];
    let cert = params.self_signed(&key).unwrap();
    std::fs::create_dir_all(pki.ca_dir()).unwrap();
    std::fs::write(pki.ca_dir().join(CA_CERT), cert.pem()).unwrap();
    std::fs::write(pki.ca_dir().join(CA_KEY), key.serialize_pem()).unwrap();
    let ca = pki.load_ca().unwrap().unwrap();
    let err = pki
        .ensure_intermediate(&ca, "issuer", &CaOptions::default())
        .unwrap_err();
    assert!(matches!(err, PkiError::CaPathLen { .. }), "{err}");
}

// SPDX-License-Identifier: Apache-2.0
//! sprig cryptographic functions: password hashing, key and certificate
//! generation, random bytes and UUIDs.
//!
//! Certificates follow sprig: RSA-2048 keys, `KeyEncipherment |
//! DigitalSignature` usage (plus `CertSign` for CAs), server and client
//! auth extended usage, random 128-bit serials. Output is random by nature.

use std::fmt::Write as _;
use std::net::IpAddr;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use rand::RngExt as _;
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, SanType, SerialNumber,
};
use rsa::pkcs1::{DecodeRsaPrivateKey as _, EncodeRsaPrivateKey as _};
use rsa::pkcs8::{EncodePrivateKey as _, LineEnding};
use rustls_pki_types::PrivatePkcs8KeyDer;
use sha1::Digest as _;

use super::{R, iarg, nargs, sarg, strval};
use crate::error::FuncError;
use crate::value::{Object, Value};
use crate::{Ctx, Templates};

/// sprig's `certificate` struct.
#[derive(Debug, Clone)]
pub(crate) struct Certificate {
    cert: String,
    key: String,
}

impl Object for Certificate {
    fn type_name(&self) -> String {
        "sprig.certificate".into()
    }

    fn field(&self, name: &str) -> Option<Value> {
        match name {
            "Cert" => Some(Value::from(self.cert.as_str())),
            "Key" => Some(Value::from(self.key.as_str())),
            _ => None,
        }
    }

    fn format(&self) -> String {
        format!("{{{} {}}}", self.cert, self.key)
    }
}

fn err(e: impl std::fmt::Display) -> FuncError {
    FuncError::msg(e.to_string())
}

/// A key pair usable for signing plus its PEM form as sprig emits it.
struct Key {
    pair: KeyPair,
    pem: String,
}

fn rsa_key(bits: usize) -> Result<rsa::PrivateKey, FuncError> {
    rsa::PrivateKey::new(&mut rand::rng(), bits)
        .map_err(|e| FuncError::msg(format!("error generating rsa key: {e}")))
}

fn key_from_rsa(k: &rsa::PrivateKey) -> Result<Key, FuncError> {
    let pkcs8 = k.to_pkcs8_der().map_err(err)?;
    let der = PrivatePkcs8KeyDer::from(pkcs8.as_bytes().to_vec());
    let pair = KeyPair::from_pkcs8_der_and_sign_algo(&der, &rcgen::PKCS_RSA_SHA256).map_err(err)?;
    let pem = k.to_pkcs1_pem(LineEnding::LF).map_err(err)?.to_string();
    Ok(Key { pair, pem })
}

fn parse_key_pem(pem: &str) -> Result<Key, FuncError> {
    if pem.contains("RSA PRIVATE KEY") {
        let k = rsa::PrivateKey::from_pkcs1_pem(pem)
            .map_err(|e| FuncError::msg(format!("parsing private key: {e}")))?;
        return key_from_rsa(&k);
    }
    let pair =
        KeyPair::from_pem(pem).map_err(|e| FuncError::msg(format!("parsing private key: {e}")))?;
    Ok(Key {
        pem: pem.to_string(),
        pair,
    })
}

fn base_params(
    cn: &str,
    ips: &Value,
    dns: &Value,
    days: i64,
) -> Result<CertificateParams, FuncError> {
    let mut p = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, cn);
    p.distinguished_name = dn;
    let now = time::OffsetDateTime::now_utc();
    p.not_before = now;
    p.not_after = now + time::Duration::days(days);
    let mut serial = [0u8; 16];
    rand::rng().fill(&mut serial);
    serial[0] &= 0x7f;
    p.serial_number = Some(SerialNumber::from_slice(&serial));
    p.key_usages = vec![
        KeyUsagePurpose::KeyEncipherment,
        KeyUsagePurpose::DigitalSignature,
    ];
    p.extended_key_usages = vec![
        ExtendedKeyUsagePurpose::ServerAuth,
        ExtendedKeyUsagePurpose::ClientAuth,
    ];
    p.is_ca = IsCa::ExplicitNoCa;
    if let Some(l) = ips.as_list() {
        for ip in l.iter() {
            let s = strval(ip);
            let addr: IpAddr = s
                .parse()
                .map_err(|_| FuncError::msg(format!("error parsing ip: {s}")))?;
            p.subject_alt_names.push(SanType::IpAddress(addr));
        }
    }
    if let Some(l) = dns.as_list() {
        for d in l.iter() {
            let s = strval(d);
            let name = s
                .clone()
                .try_into()
                .map_err(|_| FuncError::msg(format!("error parsing dns name: {s}")))?;
            p.subject_alt_names.push(SanType::DnsName(name));
        }
    }
    Ok(p)
}

fn cert_value(cert: &rcgen::Certificate, key: &Key) -> Value {
    Value::object(Certificate {
        cert: cert.pem(),
        key: key.pem.clone(),
    })
}

fn gen_ca(cn: &str, days: i64, key: &Key) -> R {
    let mut p = base_params(cn, &Value::Nil, &Value::Nil, days)?;
    p.key_usages.push(KeyUsagePurpose::KeyCertSign);
    p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let cert = p.self_signed(&key.pair).map_err(err)?;
    Ok(cert_value(&cert, key))
}

fn gen_self_signed(a: &[Value], key: &Key) -> R {
    let p = base_params(&sarg(a, 0), &a[1], &a[2], iarg(a, 3)?)?;
    let cert = p.self_signed(&key.pair).map_err(err)?;
    Ok(cert_value(&cert, key))
}

fn ca_fields(v: &Value) -> Result<(String, String), FuncError> {
    match v {
        Value::Object(o) => match (o.field("Cert"), o.field("Key")) {
            (Some(c), Some(k)) => Ok((strval(&c), strval(&k))),
            _ => Err(FuncError::msg("expected a certificate")),
        },
        Value::Map(m) => {
            let m = m.borrow();
            Ok((
                m.get("Cert").map(strval).unwrap_or_default(),
                m.get("Key").map(strval).unwrap_or_default(),
            ))
        }
        _ => Err(FuncError::msg("expected a certificate")),
    }
}

fn gen_signed(a: &[Value], key: &Key) -> R {
    let (ca_cert, ca_key) = ca_fields(&a[4])?;
    let signer = parse_key_pem(&ca_key)?;
    let issuer = Issuer::from_ca_cert_pem(&ca_cert, &signer.pair)
        .map_err(|e| FuncError::msg(format!("error parsing certificate: {e}")))?;
    let p = base_params(&sarg(a, 0), &a[1], &a[2], iarg(a, 3)?)?;
    let cert = p.signed_by(&key.pair, &issuer).map_err(err)?;
    Ok(cert_value(&cert, key))
}

fn uuidv4() -> String {
    let mut b = [0u8; 16];
    rand::rng().fill(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let mut s = String::with_capacity(36);
    for (i, x) in b.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            s.push('-');
        }
        let _ = write!(s, "{x:02x}");
    }
    s
}

fn bcrypt_hash(pw: &str) -> String {
    match bcrypt::hash_with_result(pw, bcrypt::DEFAULT_COST) {
        Ok(h) => h.format_for_version(bcrypt::Version::TwoA),
        Err(e) => format!("failed to encrypt string with bcrypt: {e}"),
    }
}

/// Read one DER TLV at `b[i..]`: (tag, content, next index).
fn der_tlv(b: &[u8], i: usize) -> Option<(u8, &[u8], usize)> {
    let tag = *b.get(i)?;
    let first = *b.get(i + 1)?;
    let (len, hdr) = if first < 0x80 {
        (usize::from(first), 2)
    } else {
        let n = usize::from(first & 0x7f);
        let mut len = 0usize;
        for k in 0..n {
            len = (len << 8) | usize::from(*b.get(i + 2 + k)?);
        }
        (len, 2 + n)
    };
    let start = i + hdr;
    Some((tag, b.get(start..start + len)?, start + len))
}

fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let n = content.len();
    if n < 0x80 {
        out.push(u8::try_from(n).unwrap_or(0));
    } else {
        let bytes: Vec<u8> = n
            .to_be_bytes()
            .into_iter()
            .skip_while(|b| *b == 0)
            .collect();
        out.push(0x80 | u8::try_from(bytes.len()).unwrap_or(0));
        out.extend(bytes);
    }
    out.extend_from_slice(content);
    out
}

/// DER of the `prime256v1` curve OID.
const P256: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];

/// Re-encode a P-256 PKCS#8 key as SEC 1 `ECPrivateKey` with the curve
/// parameters, as Go's `x509.MarshalECPrivateKey` (and sprig) emit it.
fn sec1_from_pkcs8(pkcs8: &[u8]) -> Option<Vec<u8>> {
    let (_, outer, _) = der_tlv(pkcs8, 0)?;
    let (_, _, i) = der_tlv(outer, 0)?; // version
    let (_, _, i) = der_tlv(outer, i)?; // algorithm
    let (_, inner_der, _) = der_tlv(outer, i)?; // privateKey OCTET STRING
    let (_, inner, _) = der_tlv(inner_der, 0)?;
    let (_, _, mut i) = der_tlv(inner, 0)?; // version 1
    let (_, d, next) = der_tlv(inner, i)?;
    i = next;
    let mut public = None;
    while i < inner.len() {
        let (tag, c, next) = der_tlv(inner, i)?;
        if tag == 0xa1 {
            public = Some(c.to_vec());
        }
        i = next;
    }
    let mut body = der(0x02, &[1]);
    body.extend(der(0x04, d));
    body.extend(der(0xa0, P256));
    if let Some(p) = public {
        body.extend(der(0xa1, &p));
    }
    Some(der(0x30, &body))
}

fn pem_block(label: &str, der: &[u8]) -> String {
    let b64 = B64.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        out.push('\n');
    }
    let _ = writeln!(out, "-----END {label}-----");
    out
}

pub(super) fn register(t: &mut Templates) {
    let reg =
        |t: &mut Templates, name: &str, f: fn(&mut Ctx<'_>, &[Value]) -> R| t.add_func(name, f);
    reg(t, "bcrypt", |_, a| {
        Ok(Value::from(bcrypt_hash(&sarg(a, 0))))
    });
    reg(t, "htpasswd", |_, a| {
        let (user, pw) = (sarg(a, 0), sarg(a, 1));
        if user.contains(':') {
            return Ok(Value::from(format!("invalid username: {user}")));
        }
        if sarg(a, 2) == "sha" {
            let sum = sha1::Sha1::digest(pw.as_bytes());
            return Ok(Value::from(format!("{user}:{{SHA}}{}", B64.encode(sum))));
        }
        Ok(Value::from(format!("{user}:{}", bcrypt_hash(&pw))))
    });
    reg(t, "randBytes", |_, a| {
        let n = usize::try_from(iarg(a, 0)?).map_err(|_| FuncError::msg("negative count"))?;
        let mut buf = vec![0u8; n];
        rand::rng().fill(&mut buf[..]);
        Ok(Value::from(B64.encode(buf)))
    });
    reg(t, "uuidv4", |_, _| Ok(Value::from(uuidv4())));
    reg(t, "genPrivateKey", |_, a| {
        let typ = sarg(a, 0);
        Ok(Value::from(match typ.as_str() {
            "rsa" => {
                let k = rsa_key(4096)?;
                k.to_pkcs1_pem(LineEnding::LF).map_err(err)?.to_string()
            }
            "ecdsa" => {
                let kp = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).map_err(err)?;
                let der = sec1_from_pkcs8(&kp.serialize_der())
                    .ok_or_else(|| FuncError::msg("error encoding ecdsa key"))?;
                pem_block("EC PRIVATE KEY", &der)
            }
            "ed25519" => KeyPair::generate_for(&rcgen::PKCS_ED25519)
                .map_err(err)?
                .serialize_pem(),
            "dsa" => return Err(FuncError::msg("dsa keys are not supported")),
            other => format!("Unknown type {other}"),
        }))
    });
    reg(t, "genCA", |_, a| {
        nargs(a, 2, "genCA")?;
        let key = key_from_rsa(&rsa_key(2048)?)?;
        gen_ca(&sarg(a, 0), iarg(a, 1)?, &key)
    });
    reg(t, "genCAWithKey", |_, a| {
        nargs(a, 3, "genCAWithKey")?;
        let key = parse_key_pem(&sarg(a, 2))?;
        gen_ca(&sarg(a, 0), iarg(a, 1)?, &key)
    });
    reg(t, "genSelfSignedCert", |_, a| {
        nargs(a, 4, "genSelfSignedCert")?;
        let key = key_from_rsa(&rsa_key(2048)?)?;
        gen_self_signed(a, &key)
    });
    reg(t, "genSelfSignedCertWithKey", |_, a| {
        nargs(a, 5, "genSelfSignedCertWithKey")?;
        let key = parse_key_pem(&sarg(a, 4))?;
        gen_self_signed(a, &key)
    });
    reg(t, "genSignedCert", |_, a| {
        nargs(a, 5, "genSignedCert")?;
        let key = key_from_rsa(&rsa_key(2048)?)?;
        gen_signed(a, &key)
    });
    reg(t, "genSignedCertWithKey", |_, a| {
        nargs(a, 6, "genSignedCertWithKey")?;
        let key = parse_key_pem(&sarg(a, 5))?;
        gen_signed(a, &key)
    });
    reg(t, "buildCustomCert", |_, a| {
        nargs(a, 2, "buildCustomCert")?;
        let dec = |s: String, what: &str| {
            B64.decode(s)
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
                .ok_or_else(|| FuncError::msg(format!("unable to decode base64 {what}")))
        };
        let cert = dec(sarg(a, 0), "certificate")?;
        let key = dec(sarg(a, 1), "private key")?;
        Ok(Value::object(Certificate { cert, key }))
    });
}

// SPDX-License-Identifier: Apache-2.0
//! OpenSSH `known_hosts` parsing and lookup.
//!
//! Supported: plain and hashed (`|1|salt|hmac`) host fields, comma-separated
//! host lists with `*`/`?` wildcards and `!` negation, `[host]:port` for
//! non-default ports and `@revoked` lines. `@cert-authority` lines are
//! ignored (host certificates are not accepted). Malformed lines are
//! skipped, as OpenSSH does.

use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use hmac::{KeyInit as _, Mac as _};
use sha2::Digest as _;

/// `SHA256:<base64>` fingerprint of a public key blob, as OpenSSH prints it.
pub fn fingerprint_sha256(blob: &[u8]) -> String {
    format!(
        "SHA256:{}",
        STANDARD_NO_PAD.encode(sha2::Sha256::digest(blob))
    )
}

/// The name a host is recorded under: `host` for port 22, else `[host]:port`.
pub(crate) fn host_label(host: &str, port: u16) -> String {
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if port == 22 {
        host
    } else {
        format!("[{host}]:{port}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Hosts {
    Hashed { salt: Vec<u8>, hash: Vec<u8> },
    Patterns(Vec<String>),
}

impl Hosts {
    fn matches(&self, label: &str) -> bool {
        match self {
            Self::Hashed { salt, hash } => {
                let Ok(mut mac) = hmac::Hmac::<sha1::Sha1>::new_from_slice(salt) else {
                    return false;
                };
                mac.update(label.as_bytes());
                mac.verify_slice(hash).is_ok()
            }
            Self::Patterns(list) => {
                let mut positive = false;
                for p in list {
                    if let Some(neg) = p.strip_prefix('!') {
                        if glob(neg.as_bytes(), label.as_bytes()) {
                            return false;
                        }
                    } else if glob(p.as_bytes(), label.as_bytes()) {
                        positive = true;
                    }
                }
                positive
            }
        }
    }
}

/// `*` and `?` wildcard match.
fn glob(pat: &[u8], s: &[u8]) -> bool {
    let (mut p, mut i) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while i < s.len() {
        if p < pat.len() && (pat[p] == b'?' || pat[p] == s[i]) {
            p += 1;
            i += 1;
        } else if p < pat.len() && pat[p] == b'*' {
            star = Some((p, i));
            p += 1;
        } else if let Some((sp, si)) = star {
            p = sp + 1;
            i = si + 1;
            star = Some((sp, si + 1));
        } else {
            return false;
        }
    }
    pat[p..].iter().all(|c| *c == b'*')
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    line: usize,
    revoked: bool,
    hosts: Hosts,
    key_type: String,
    blob: Vec<u8>,
}

/// Result of looking a host key up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Lookup {
    /// A non-revoked entry for this host has this key.
    Trusted { line: usize },
    /// The key is listed under `@revoked`.
    Revoked { line: usize },
    /// The host is listed, but only with other keys (these lines).
    Mismatch { lines: Vec<usize> },
    /// The host is not listed.
    Unknown,
}

/// A parsed `known_hosts` file.
#[derive(Debug, Clone, Default)]
pub(crate) struct KnownHosts {
    path: PathBuf,
    entries: Vec<Entry>,
}

impl KnownHosts {
    /// Read `path`; a missing file is an empty list.
    pub(crate) fn load(path: &Path) -> std::io::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(Self::parse(&text, path)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                path: path.to_owned(),
                entries: Vec::new(),
            }),
            Err(e) => Err(e),
        }
    }

    pub(crate) fn parse(text: &str, path: &Path) -> Self {
        let entries = text
            .lines()
            .enumerate()
            .filter_map(|(i, l)| {
                let e = parse_line(l, i + 1);
                if e.is_none() && !is_blank_or_comment(l) && !l.trim_start().starts_with('@') {
                    tracing::debug!(path = %path.display(), line = i + 1, "malformed line");
                }
                e
            })
            .collect();
        Self {
            path: path.to_owned(),
            entries,
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Look up `blob` for `host:port`.
    pub(crate) fn lookup(&self, host: &str, port: u16, blob: &[u8]) -> Lookup {
        let label = host_label(host, port);
        let for_host = || self.entries.iter().filter(|e| e.hosts.matches(&label));
        if let Some(e) = for_host().find(|e| e.revoked && e.blob == blob) {
            return Lookup::Revoked { line: e.line };
        }
        let mut lines = Vec::new();
        for e in for_host().filter(|e| !e.revoked) {
            if e.blob == blob {
                return Lookup::Trusted { line: e.line };
            }
            lines.push(e.line);
        }
        if lines.is_empty() {
            Lookup::Unknown
        } else {
            Lookup::Mismatch { lines }
        }
    }

    /// Key types recorded for this host, to prefer them during negotiation.
    pub(crate) fn key_types(&self, host: &str, port: u16) -> Vec<String> {
        let label = host_label(host, port);
        let mut v: Vec<String> = Vec::new();
        for e in self
            .entries
            .iter()
            .filter(|e| !e.revoked && e.hosts.matches(&label))
        {
            if !v.contains(&e.key_type) {
                v.push(e.key_type.clone());
            }
        }
        v
    }
}

fn is_blank_or_comment(l: &str) -> bool {
    let t = l.trim();
    t.is_empty() || t.starts_with('#')
}

fn parse_line(line: &str, n: usize) -> Option<Entry> {
    if is_blank_or_comment(line) {
        return None;
    }
    let mut fields = line.split_ascii_whitespace();
    let mut first = fields.next()?;
    let mut revoked = false;
    if first.starts_with('@') {
        match first {
            "@revoked" => revoked = true,
            // CA lines and unknown markers never make a plain key trusted.
            _ => return None,
        }
        first = fields.next()?;
    }
    let key_type = fields.next()?.to_owned();
    let blob = STANDARD.decode(fields.next()?).ok()?;
    let hosts = parse_hosts(first)?;
    Some(Entry {
        line: n,
        revoked,
        hosts,
        key_type,
        blob,
    })
}

fn parse_hosts(field: &str) -> Option<Hosts> {
    if let Some(rest) = field.strip_prefix("|1|") {
        let (salt, hash) = rest.split_once('|')?;
        let (salt, hash) = (STANDARD.decode(salt).ok()?, STANDARD.decode(hash).ok()?);
        return Some(Hosts::Hashed { salt, hash });
    }
    let list: Vec<String> = field
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    (!list.is_empty()).then_some(Hosts::Patterns(list))
}

/// Append a plain entry for `host:port`, creating the file (0600) and its
/// directory (0700) if needed.
pub(crate) fn append(
    path: &Path,
    host: &str,
    port: u16,
    key_type: &str,
    blob: &[u8],
) -> std::io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b.create(dir)?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.append(true).create(true).read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut f = opts.open(path)?;
    let needs_newline = {
        let len = f.seek(SeekFrom::End(0))?;
        if len == 0 {
            false
        } else {
            f.seek(SeekFrom::End(-1))?;
            let mut last = [0u8; 1];
            f.read_exact(&mut last)?;
            last[0] != b'\n'
        }
    };
    let line = format!(
        "{}{} {key_type} {}\n",
        if needs_newline { "\n" } else { "" },
        host_label(host, port),
        STANDARD.encode(blob)
    );
    f.write_all(line.as_bytes())?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &[u8] = b"key-a";
    const B: &[u8] = b"key-b";

    fn b64(b: &[u8]) -> String {
        STANDARD.encode(b)
    }

    fn hashed(label: &str, salt: &[u8]) -> String {
        let mut mac = hmac::Hmac::<sha1::Sha1>::new_from_slice(salt).unwrap();
        mac.update(label.as_bytes());
        format!("|1|{}|{}", b64(salt), b64(&mac.finalize().into_bytes()))
    }

    fn kh(text: &str) -> KnownHosts {
        KnownHosts::parse(text, Path::new("/kh"))
    }

    #[test]
    fn plain_entries_and_lists() {
        let k = kh(&format!(
            "# comment\n\nnode1,10.0.0.1 ssh-ed25519 {a}\nNODE2 ssh-ed25519 {b} c\n",
            a = b64(A),
            b = b64(B)
        ));
        assert_eq!(k.lookup("node1", 22, A), Lookup::Trusted { line: 3 });
        assert_eq!(k.lookup("10.0.0.1", 22, A), Lookup::Trusted { line: 3 });
        assert_eq!(k.lookup("Node2", 22, B), Lookup::Trusted { line: 4 });
        assert_eq!(
            k.lookup("node1", 22, B),
            Lookup::Mismatch { lines: vec![3] }
        );
        assert_eq!(k.lookup("other", 22, A), Lookup::Unknown);
        assert_eq!(k.key_types("node1", 22), ["ssh-ed25519"]);
    }

    #[test]
    fn ports_use_bracket_syntax() {
        let k = kh(&format!("[node]:2222 ssh-ed25519 {}\n", b64(A)));
        assert_eq!(k.lookup("node", 2222, A), Lookup::Trusted { line: 1 });
        assert_eq!(k.lookup("node", 22, A), Lookup::Unknown);
        let k = kh(&format!("node ssh-ed25519 {}\n", b64(A)));
        assert_eq!(k.lookup("node", 2222, A), Lookup::Unknown);
        assert_eq!(host_label("::1", 22), "::1");
        assert_eq!(host_label("::1", 2200), "[::1]:2200");
    }

    #[test]
    fn hashed_entries() {
        let k = kh(&format!(
            "{} ssh-ed25519 {}\n{} ssh-ed25519 {}\n",
            hashed("node", b"salt-one-xxxxxxxxxxx"),
            b64(A),
            hashed("[node]:2222", b"salt-two-xxxxxxxxxxx"),
            b64(B)
        ));
        assert_eq!(k.lookup("node", 22, A), Lookup::Trusted { line: 1 });
        assert_eq!(k.lookup("node", 2222, B), Lookup::Trusted { line: 2 });
        assert_eq!(k.lookup("nodex", 22, A), Lookup::Unknown);
    }

    #[test]
    fn wildcards_and_negation() {
        let k = kh(&format!("*.edge,!bad.edge ssh-ed25519 {}\n", b64(A)));
        assert_eq!(k.lookup("n1.edge", 22, A), Lookup::Trusted { line: 1 });
        assert_eq!(k.lookup("bad.edge", 22, A), Lookup::Unknown);
        assert!(glob(b"n?de*", b"node-1"));
        assert!(!glob(b"n?de", b"nde"));
    }

    #[test]
    fn markers() {
        let k = kh(&format!(
            "@revoked * ssh-ed25519 {a}\nnode ssh-ed25519 {a}\n@cert-authority * ssh-ed25519 {b}\n\
             garbage\nnode ssh-ed25519 !!notbase64\n",
            a = b64(A),
            b = b64(B)
        ));
        assert_eq!(k.lookup("node", 22, A), Lookup::Revoked { line: 1 });
        // The CA line does not make B trusted for anyone.
        assert_eq!(k.lookup("other", 22, B), Lookup::Unknown);
        assert_eq!(k.entries.len(), 2);
    }

    #[test]
    fn fingerprint_matches_openssh() {
        // `ssh-keygen -lf` of this key prints the value below.
        let blob = STANDARD
            .decode("AAAAC3NzaC1lZDI1NTE5AAAAILPhVzNvCfZ98cu6alQLK4afOplH3lImna5qlRA0+IBI")
            .unwrap();
        assert_eq!(
            fingerprint_sha256(&blob),
            "SHA256:g9tPXMhZ7IAmbeBG3GTv+kDZw+taKy8Ap+NB3OWYoj8"
        );
    }

    #[test]
    fn append_creates_and_separates_lines() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub/known_hosts");
        append(&p, "node", 2222, "ssh-ed25519", A).unwrap();
        std::fs::write(&p, std::fs::read_to_string(&p).unwrap().trim_end()).unwrap();
        append(&p, "other", 22, "ssh-ed25519", B).unwrap();
        let k = KnownHosts::load(&p).unwrap();
        assert_eq!(k.lookup("node", 2222, A), Lookup::Trusted { line: 1 });
        assert_eq!(k.lookup("other", 22, B), Lookup::Trusted { line: 2 });
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(p.parent().unwrap())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }
}

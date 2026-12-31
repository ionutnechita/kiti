// SPDX-License-Identifier: Apache-2.0
//! The partial Ubuntu archive of `spec.os.packageMirror` (pure parts):
//! reading the signed `InRelease` and the `Packages` indices, reading the
//! resolver's answer, and what a node's apt is told.
//!
//! The served tree is the archive's own layout: `dists/<suite>/InRelease`
//! unchanged, the `Packages.gz` indices it lists (also under `by-hash/`),
//! and only the `.deb`s the nodes need under `pool/`. apt on the node
//! verifies the archive signature, the index hashes and the package hashes
//! itself; nothing is re-signed.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

/// Ubuntu release the mirror serves (the 24.04 images).
pub const RELEASE: &str = "noble";
/// Its suites: the release, updates and security pockets.
pub const SUITES: [&str; 3] = ["noble", "noble-updates", "noble-security"];
/// Components of each suite (all of them, as on a stock image).
pub const COMPONENTS: [&str; 4] = ["main", "restricted", "universe", "multiverse"];
/// Archive snapshots: `<ARCHIVE>/<snapshot>/dists/…`.
pub const ARCHIVE: &str = "https://snapshot.ubuntu.com/ubuntu";
/// The distribution keyring (in the resolver image and on the nodes).
pub const KEYRING: &str = "/usr/share/keyrings/ubuntu-archive-keyring.gpg";
/// Where a node keeps the kiti CA for the mirror's TLS certificate.
pub const NODE_CA: &str = "/etc/apt/kiti-mirror-ca.crt";

/// Pinned Ubuntu 24.04 image (multi-arch index digest) the dependency
/// resolver and the signature check run in: its `apt`, `gpgv` and archive
/// keyring are the distribution's.
pub const RESOLVER_IMAGE: &str = "docker.io/library/ubuntu:noble-20261214@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09";

/// Exit code of [`resolver_script`] when `gpgv` refuses the first suite's
/// signature; one more for each further suite. A check that could not run
/// (no keyring, `gpgv` missing or killed) ends with 1.
const BAD_SIGNATURE: usize = 70;

/// Debian architecture of a Rust `std::env::consts::ARCH`, for the
/// architectures the archive at [`ARCHIVE`] carries.
pub fn deb_arch(arch: &str) -> Option<&'static str> {
    match arch {
        "x86_64" => Some("amd64"),
        _ => None,
    }
}

/// Index files of one suite, relative to `dists/<suite>/`.
pub fn index_paths(arch: &str) -> Vec<String> {
    COMPONENTS
        .iter()
        .map(|c| format!("{c}/binary-{arch}/Packages.gz"))
        .collect()
}

/// The signed text of a clear-signed `InRelease`. Strict: exactly one
/// signed message and nothing around it, so the text read is the text
/// the signature covers.
pub fn clearsigned_body(text: &str) -> Result<String, String> {
    let rest = text
        .strip_prefix("-----BEGIN PGP SIGNED MESSAGE-----\n")
        .ok_or("not a clear-signed message")?;
    // Armor headers (`Hash: SHA512`), then an empty line.
    let (headers, rest) = rest.split_once("\n\n").ok_or("no armor header end")?;
    if !headers.lines().all(|l| l.starts_with("Hash: ")) {
        return Err("unexpected armor header".into());
    }
    let (body, sig) = rest
        .split_once("\n-----BEGIN PGP SIGNATURE-----\n")
        .ok_or("no signature")?;
    let end = "-----END PGP SIGNATURE-----";
    let tail = sig.find(end).ok_or("unterminated signature")?;
    if !sig[tail + end.len()..].trim().is_empty()
        || sig[..tail].contains("-----")
        || body.contains("-----BEGIN PGP")
    {
        return Err("data outside the signed message".into());
    }
    let mut out = String::with_capacity(body.len());
    for line in body.split('\n') {
        let line = match line.strip_prefix("- ") {
            Some(l) => l,
            None if line.starts_with('-') => return Err("line not dash-escaped".into()),
            None => line,
        };
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}

/// One file listed in a release file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub size: u64,
    pub sha256: String,
}

/// The fields of a release file kiti uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub suite: String,
    pub codename: String,
    /// `SHA256` entries by path (`main/binary-amd64/Packages.gz`).
    pub sha256: BTreeMap<String, Listed>,
}

/// Parse a release file (the signed text of `InRelease`).
pub fn parse_release(body: &str) -> Result<Release, String> {
    let (mut suite, mut codename) = (None, None);
    let mut sha256 = BTreeMap::new();
    let mut in_sha = false;
    for line in body.lines() {
        if let Some(entry) = line.strip_prefix(' ') {
            if in_sha {
                let f: Vec<&str> = entry.split_whitespace().collect();
                let [hex, size, path] = f[..] else {
                    return Err(format!("bad SHA256 entry `{entry}`"));
                };
                if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(format!("bad SHA256 entry `{entry}`"));
                }
                let size = size.parse().map_err(|_| format!("bad size in `{entry}`"))?;
                sha256.insert(
                    path.to_owned(),
                    Listed {
                        size,
                        sha256: hex.to_ascii_lowercase(),
                    },
                );
            }
            continue;
        }
        in_sha = false;
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        match k {
            "Suite" => suite = Some(v.trim().to_owned()),
            "Codename" => codename = Some(v.trim().to_owned()),
            "SHA256" => in_sha = true,
            _ => {}
        }
    }
    Ok(Release {
        suite: suite.ok_or("no `Suite`")?,
        codename: codename.ok_or("no `Codename`")?,
        sha256,
    })
}

/// A package the nodes may install: `(name, version, architecture)`.
pub type PackageId = (String, String, String);

/// One `Packages` stanza, as far as kiti needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: PackageId,
    /// Path in the archive (`pool/main/j/jq/jq_….deb`).
    pub filename: String,
    pub sha256: String,
}

/// The stanzas of a `Packages` index whose id is in `wanted`.
pub fn select_packages(text: &str, wanted: &BTreeSet<PackageId>) -> Vec<Entry> {
    let mut out = Vec::new();
    for stanza in text.split("\n\n") {
        let mut f: BTreeMap<&str, &str> = BTreeMap::new();
        for line in stanza.lines() {
            if line.starts_with([' ', '\t']) {
                continue;
            }
            if let Some((k, v)) = line.split_once(':') {
                f.insert(k, v.trim());
            }
        }
        let (Some(p), Some(v), Some(a), Some(file), Some(sha)) = (
            f.get("Package"),
            f.get("Version"),
            f.get("Architecture"),
            f.get("Filename"),
            f.get("SHA256"),
        ) else {
            continue;
        };
        let id = ((*p).to_owned(), (*v).to_owned(), (*a).to_owned());
        if wanted.contains(&id) {
            out.push(Entry {
                id,
                filename: (*file).to_owned(),
                sha256: sha.to_ascii_lowercase(),
            });
        }
    }
    out
}

/// The packages of an `apt-get install --simulate` run (`Inst` lines:
/// `Inst jq (1.7.1-3ubuntu0.24.04.3 Ubuntu:24.04/noble-updates [amd64])`).
pub fn parse_simulation(out: &str) -> Result<BTreeSet<PackageId>, String> {
    let mut ids = BTreeSet::new();
    for line in out.lines() {
        let Some(rest) = line.strip_prefix("Inst ") else {
            continue;
        };
        let bad = || format!("unexpected line `{line}`");
        let (name, rest) = rest.split_once(' ').ok_or_else(bad)?;
        // An upgrade shows the installed version first: `[1.0] (…)`.
        let rest = match rest.strip_prefix('[') {
            Some(r) => r.split_once("] ").ok_or_else(bad)?.1,
            None => rest,
        };
        let inner = rest.strip_prefix('(').ok_or_else(bad)?;
        let inner = &inner[..inner.find(')').ok_or_else(bad)?];
        let version = inner.split(' ').next().ok_or_else(bad)?;
        let arch = inner
            .rsplit_once('[')
            .and_then(|(_, a)| a.strip_suffix(']'))
            .ok_or_else(bad)?;
        let name = name.split(':').next().unwrap_or(name);
        ids.insert((name.to_owned(), version.to_owned(), arch.to_owned()));
    }
    if ids.is_empty() {
        return Err("apt chose no package".into());
    }
    Ok(ids)
}

/// Whether `p` is a plain archive path under `pool/` (no `..`, no
/// absolute path, no odd characters), safe to join to a directory.
pub fn valid_pool_path(p: &str) -> bool {
    p.starts_with("pool/")
        && std::path::Path::new(p)
            .extension()
            .is_some_and(|e| e == "deb")
        && p.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
        && p.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._+~-%".contains(&b))
}

/// The suite whose signature check ended [`resolver_script`] with `code`.
pub fn badly_signed(code: i64) -> Option<&'static str> {
    let n = usize::try_from(code).ok()?.checked_sub(BAD_SIGNATURE)?;
    SUITES.get(n).copied()
}

/// The shell script the resolver container runs, with the architecture
/// and the packages as its arguments (`$1`, `$2…`). It checks each
/// `InRelease` against the distribution keyring, then lets apt read the
/// mirror (verifying signature and index hashes again) and pick the
/// packages and their dependency closure for a system with nothing
/// installed, with recommends, as cloud-init installs them.
pub fn resolver_script() -> String {
    let suites = SUITES.join(" ");
    let components = COMPONENTS.join(" ");
    format!(
        r#"set -eu
arch=$1; shift
bad={BAD_SIGNATURE}
test -r {KEYRING}
for s in {suites}; do
  f=/mirror/dists/$s/InRelease
  test -r "$f"
  rc=0; gpgv --keyring {KEYRING} "$f" || rc=$?
  case $rc in
    0) ;;
    1|2) exit $bad ;;
    *) echo "gpgv did not run to its end (exit code $rc)" >&2; exit 1 ;;
  esac
  bad=$((bad+1))
done
w=/work/apt
rm -rf "$w"; mkdir -p "$w/lists/partial" "$w/cache/archives/partial" "$w/etc/apt.conf.d" "$w/etc/preferences.d" "$w/etc/sources.list.d"
: > "$w/status"
printf 'Types: deb\nURIs: file:/mirror\nSuites: %s\nComponents: %s\nSigned-By: %s\nTargets: Packages\n' '{suites}' '{components}' '{KEYRING}' > "$w/etc/sources.list.d/mirror.sources"
a() {{ apt-get -q -o Dir::Etc="$w/etc" -o Dir::State="$w" -o Dir::State::status="$w/status" -o Dir::Cache="$w/cache" -o Debug::NoLocking=1 -o APT::Architecture="$arch" -o APT::Architectures::="$arch" -o Acquire::Languages=none -o Acquire::CompressionTypes::Order::=gz "$@"; }}
a update
a --simulate install -- "$@" > /work/inst.txt
"#
    )
}

/// What a node's apt is pointed at: the mirror over TLS.
#[derive(Clone, Debug)]
pub struct AptSource {
    /// Base URL of the served tree (`https://<address>:6385/images/apt-…/`).
    pub url: String,
    /// Host part of `url`, as apt names it in `Acquire::https::<host>`.
    pub host: String,
    /// The kiti CA (PEM) the server certificate chains to.
    pub ca_pem: String,
}

/// cloud-config for [`AptSource`]: the `apt` key (the mirror is the only
/// source, verified with the distribution keyring; only `Packages`
/// indices, gzip) and the CA file it trusts for that host only.
pub fn apt_user_data(src: &AptSource) -> (Value, Value) {
    let host = &src.host;
    let sources = format!(
        "Types: deb\nURIs: {}\nSuites: {}\nComponents: {}\nSigned-By: {KEYRING}\nTargets: Packages\n",
        src.url,
        SUITES.join(" "),
        COMPONENTS.join(" "),
    );
    let conf = format!(
        "Acquire::https::{host}::CaInfo \"{NODE_CA}\";\n\
         Acquire::CompressionTypes::Order:: \"gz\";\n\
         Acquire::Languages \"none\";\n"
    );
    (
        json!({
            "preserve_sources_list": false,
            "sources_list": sources,
            "conf": conf,
        }),
        json!({"path": NODE_CA, "content": src.ca_pem, "permissions": "0644"}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIGNED: &str = "-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA512\n\n\
Origin: Ubuntu\nSuite: noble-updates\nCodename: noble\nMD5Sum:\n 00 1 main/x\nSHA256:\n \
e0d7e4cbb09d2aa7f9e104a1488817417bc9d85f3e5d9a21156a52ec641ae531          1808488 main/binary-amd64/Packages.gz\n \
8f6f71ae839c8cba390a7643fcbbdacddb0bc7d12c1583a2dd80a1f8443a30e5          7165069 main/binary-amd64/Packages\n\
Acquire-By-Hash: yes\n- -dashed\n-----BEGIN PGP SIGNATURE-----\n\nAAAA\n=x\n-----END PGP SIGNATURE-----\n";

    #[test]
    fn signed_body_and_release() {
        let body = clearsigned_body(SIGNED).unwrap();
        assert!(body.starts_with("Origin: Ubuntu\n"));
        assert!(body.ends_with("Acquire-By-Hash: yes\n-dashed\n"));
        let r = parse_release(&body).unwrap();
        assert_eq!(
            (r.suite.as_str(), r.codename.as_str()),
            ("noble-updates", "noble")
        );
        assert_eq!(
            r.sha256["main/binary-amd64/Packages.gz"],
            Listed {
                size: 1_808_488,
                sha256: "e0d7e4cbb09d2aa7f9e104a1488817417bc9d85f3e5d9a21156a52ec641ae531".into()
            }
        );
        assert_eq!(r.sha256.len(), 2, "MD5Sum entries are not read");
    }

    #[test]
    fn signed_body_is_strict() {
        let after = format!("{SIGNED}Suite: evil\n");
        let before = format!("Suite: evil\n{SIGNED}");
        let twice = SIGNED.replacen(
            "\n-----BEGIN PGP SIGNATURE-----\n",
            "\n-----BEGIN PGP SIGNATURE-----\nA\n-----END PGP SIGNATURE-----\n-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA512\n\nSuite: evil\n-----BEGIN PGP SIGNATURE-----\n",
            1,
        );
        let header = SIGNED.replace("Hash: SHA512", "Comment: x");
        let undashed = SIGNED.replace("- -dashed", "-dashed");
        for bad in [
            after.as_str(),
            &before,
            &twice,
            &header,
            &undashed,
            "Suite: x\n",
        ] {
            assert!(clearsigned_body(bad).is_err(), "{bad}");
        }
        assert!(parse_release("Suite: x\nSHA256:\n zz 1 a\n").is_err());
        assert!(parse_release("Codename: noble\n").is_err());
    }

    #[test]
    fn simulation_and_selection() {
        let out = "NOTE: This is only a simulation!\n\
Inst gcc-14-base (14.2.0-4ubuntu2~24.04.2 Ubuntu:24.04/noble-security [amd64])\n\
Inst libgcc-s1 (14.2.0-4ubuntu2~24.04.2 Ubuntu:24.04/noble-security [amd64]) []\n\
Inst libc6 (2.39-0ubuntu8.13 Ubuntu:24.04/noble-updates, Ubuntu:24.04/noble-security [amd64])\n\
Inst tzdata [2024a-1] (2024b-0ubuntu0.24.04 Ubuntu:24.04/noble-updates [all])\n\
Conf jq (1.7.1-3ubuntu0.24.04.3 Ubuntu:24.04/noble-updates [amd64])\n";
        let ids = parse_simulation(out).unwrap();
        let id = |n: &str, v: &str, a: &str| (n.to_owned(), v.to_owned(), a.to_owned());
        assert_eq!(
            ids,
            BTreeSet::from([
                id("gcc-14-base", "14.2.0-4ubuntu2~24.04.2", "amd64"),
                id("libgcc-s1", "14.2.0-4ubuntu2~24.04.2", "amd64"),
                id("libc6", "2.39-0ubuntu8.13", "amd64"),
                id("tzdata", "2024b-0ubuntu0.24.04", "all"),
            ])
        );
        assert!(parse_simulation("Reading package lists...\n").is_err());
        assert!(parse_simulation("Inst broken\n").is_err());

        let index = "Package: libc6\nArchitecture: amd64\nVersion: 2.39-0ubuntu8.13\n\
Description: GNU C Library\n continuation: ignored\nFilename: pool/main/g/glibc/libc6_2.39-0ubuntu8.13_amd64.deb\n\
SHA256: E6FE66BFD5BBB40043020611458689937464965F928832128BB952DEB6C4E37F\n\n\
Package: libc6\nArchitecture: amd64\nVersion: 2.39-0ubuntu8\nFilename: pool/old.deb\nSHA256: 00\n";
        let got = select_packages(index, &ids);
        assert_eq!(got.len(), 1);
        assert_eq!(
            got[0].filename,
            "pool/main/g/glibc/libc6_2.39-0ubuntu8.13_amd64.deb"
        );
        assert_eq!(
            got[0].sha256,
            "e6fe66bfd5bbb40043020611458689937464965f928832128bb952deb6c4e37f"
        );
    }

    #[test]
    fn pool_paths() {
        assert!(valid_pool_path(
            "pool/main/g/gcc-14/gcc-14-base_14.2.0-4ubuntu2~24.04.2_amd64.deb"
        ));
        for bad in [
            "/etc/passwd",
            "pool/../x.deb",
            "pool//x.deb",
            "dists/noble/x.deb",
            "pool/x",
            "pool/a b.deb",
        ] {
            assert!(!valid_pool_path(bad), "{bad}");
        }
        assert_eq!(deb_arch("x86_64"), Some("amd64"));
        assert_eq!(deb_arch("aarch64"), None);
        assert_eq!(index_paths("amd64")[2], "universe/binary-amd64/Packages.gz");
    }

    #[test]
    fn node_apt_config() {
        let (apt, file) = apt_user_data(&AptSource {
            url: "https://172.30.61.1:6385/images/apt-20261213T000000Z/".into(),
            host: "172.30.61.1".into(),
            ca_pem: "PEM".into(),
        });
        let sources = apt["sources_list"].as_str().unwrap();
        assert!(sources.contains("URIs: https://172.30.61.1:6385/images/apt-20261213T000000Z/\n"));
        assert!(sources.contains(&format!("Signed-By: {KEYRING}\n")));
        assert!(!sources.contains("trusted"));
        assert_eq!(apt["preserve_sources_list"], false);
        assert!(
            apt["conf"]
                .as_str()
                .unwrap()
                .contains("Acquire::https::172.30.61.1::CaInfo \"/etc/apt/kiti-mirror-ca.crt\";")
        );
        assert_eq!(file["path"], NODE_CA);
        assert_eq!(file["content"], "PEM");
        let script = resolver_script();
        assert!(script.contains("gpgv --keyring /usr/share/keyrings/ubuntu-archive-keyring.gpg"));
        assert!(script.contains("noble noble-updates noble-security"));
    }
}

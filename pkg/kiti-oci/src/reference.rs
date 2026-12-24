// SPDX-License-Identifier: Apache-2.0
//! Image references and their rewriting onto a mirror registry.
//!
//! Parsing follows the usual container-tool normalisation: a reference
//! without a registry is on `docker.io`, single-component Docker Hub names
//! live under `library/`, and a reference with neither tag nor digest means
//! `:latest`.
//!
//! | input                              | result                                   |
//! |------------------------------------|------------------------------------------|
//! | `nginx`                            | `docker.io/library/nginx:latest`         |
//! | `bitnami/redis:7`                  | `docker.io/bitnami/redis:7`              |
//! | `registry.local:9000/a/b:1@sha256:…` | registry `registry.local:9000`, tag `1`, digest |
//! | `ghcr.io/x/y@sha256:…`             | digest only, no tag                      |
//! | `oci://ghcr.io/x/chart:1.0`        | the `oci://` prefix (Helm style) is ignored |

use std::fmt;
use std::str::FromStr;

use kiti_artifact::Digest;

use crate::OciError;

/// Registry name used for references without one.
pub const DOCKER_HUB: &str = "docker.io";
/// Host that serves the Docker Hub registry API.
pub const DOCKER_HUB_API_HOST: &str = "registry-1.docker.io";
/// Tag used when a reference names neither tag nor digest.
pub const DEFAULT_TAG: &str = "latest";

const MAX_NAME_LEN: usize = 255;
const MAX_TAG_LEN: usize = 128;

/// A parsed, normalised image reference.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Reference {
    registry: String,
    repository: String,
    tag: Option<String>,
    digest: Option<Digest>,
}

impl Reference {
    /// Parse `input` with normalisation (see the module docs).
    pub fn parse(input: &str) -> Result<Self, OciError> {
        let invalid = |reason| OciError::InvalidReference {
            input: input.chars().take(300).collect(),
            reason,
        };
        let s = input.strip_prefix("oci://").unwrap_or(input);
        if s.is_empty() {
            return Err(invalid("empty reference"));
        }
        let (name_tag, digest) = match s.split_once('@') {
            Some((n, d)) => (
                n,
                Some(d.parse::<Digest>().map_err(|_| invalid("bad digest"))?),
            ),
            None => (s, None),
        };
        let last_slash = name_tag.rfind('/').map_or(0, |i| i + 1);
        let (name, tag) = match name_tag[last_slash..].rfind(':') {
            Some(i) => {
                let at = last_slash + i;
                (&name_tag[..at], Some(&name_tag[at + 1..]))
            }
            None => (name_tag, None),
        };
        if let Some(t) = tag
            && !valid_tag(t)
        {
            return Err(invalid("bad tag"));
        }
        let (registry, repository) = match name.split_once('/') {
            Some((first, rest))
                if first.contains(['.', ':'])
                    || first == "localhost"
                    || first.bytes().any(|b| b.is_ascii_uppercase()) =>
            {
                (first.to_owned(), rest.to_owned())
            }
            _ => (DOCKER_HUB.to_owned(), name.to_owned()),
        };
        let registry = if registry == "index.docker.io" {
            DOCKER_HUB.to_owned()
        } else {
            registry
        };
        if !valid_registry(&registry) {
            return Err(invalid("bad registry host"));
        }
        let repository = if registry == DOCKER_HUB && !repository.contains('/') {
            format!("library/{repository}")
        } else {
            repository
        };
        if !valid_repository(&repository) {
            return Err(invalid(
                "bad repository (lowercase letters, digits and . _ - separators)",
            ));
        }
        let tag = match (tag, &digest) {
            (Some(t), _) => Some(t.to_owned()),
            (None, Some(_)) => None,
            (None, None) => Some(DEFAULT_TAG.to_owned()),
        };
        Ok(Self {
            registry,
            repository,
            tag,
            digest,
        })
    }

    /// Build a reference from parts; `registry` and `repository` are
    /// validated but not normalised.
    pub fn new(registry: &str, repository: &str) -> Result<Self, OciError> {
        let invalid = |reason| OciError::InvalidReference {
            input: format!("{registry}/{repository}"),
            reason,
        };
        if !valid_registry(registry) {
            return Err(invalid("bad registry host"));
        }
        if !valid_repository(repository) {
            return Err(invalid("bad repository"));
        }
        Ok(Self {
            registry: registry.to_owned(),
            repository: repository.to_owned(),
            tag: None,
            digest: None,
        })
    }

    /// Registry name as written in references (`docker.io`, `host:port`).
    pub fn registry(&self) -> &str {
        &self.registry
    }

    /// Host (and port) serving the registry API: `registry-1.docker.io` for
    /// Docker Hub, the registry name otherwise.
    pub fn api_host(&self) -> &str {
        if self.registry == DOCKER_HUB {
            DOCKER_HUB_API_HOST
        } else {
            &self.registry
        }
    }

    pub fn repository(&self) -> &str {
        &self.repository
    }

    pub fn tag(&self) -> Option<&str> {
        self.tag.as_deref()
    }

    pub fn digest(&self) -> Option<&Digest> {
        self.digest.as_ref()
    }

    /// The same reference with `tag` (validated) instead of its tag.
    pub fn with_tag(mut self, tag: &str) -> Result<Self, OciError> {
        if !valid_tag(tag) {
            return Err(OciError::InvalidReference {
                input: tag.to_owned(),
                reason: "bad tag",
            });
        }
        self.tag = Some(tag.to_owned());
        Ok(self)
    }

    /// The same reference pinned to `digest`.
    #[must_use]
    pub fn with_digest(mut self, digest: Digest) -> Self {
        self.digest = Some(digest);
        self
    }

    /// The same reference without a tag.
    #[must_use]
    pub fn without_tag(mut self) -> Self {
        self.tag = None;
        self
    }

    /// The same reference without a digest.
    #[must_use]
    pub fn without_digest(mut self) -> Self {
        self.digest = None;
        self
    }

    /// The same registry and repository with neither tag nor digest.
    #[must_use]
    pub fn repo_only(&self) -> Self {
        Self {
            registry: self.registry.clone(),
            repository: self.repository.clone(),
            tag: None,
            digest: None,
        }
    }

    /// What a manifest request uses: the digest when pinned, else the tag.
    pub fn manifest_selector(&self) -> String {
        match (&self.digest, &self.tag) {
            (Some(d), _) => d.to_string(),
            (None, Some(t)) => t.clone(),
            (None, None) => DEFAULT_TAG.to_owned(),
        }
    }

    /// `registry/repository` without tag or digest.
    pub fn name(&self) -> String {
        format!("{}/{}", self.registry, self.repository)
    }
}

impl fmt::Display for Reference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.registry, self.repository)?;
        if let Some(t) = &self.tag {
            write!(f, ":{t}")?;
        }
        if let Some(d) = &self.digest {
            write!(f, "@{d}")?;
        }
        Ok(())
    }
}

impl FromStr for Reference {
    type Err = OciError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// Where images from other registries land in a mirror registry.
///
/// By default `<source-registry>/<repository>` becomes
/// `<mirror>/[<namespace>/]<source-registry>/<repository>`, keeping tag and
/// digest: `docker.io/library/nginx:1.27` →
/// `registry.local:9000/docker.io/library/nginx:1.27`. Keeping the source
/// host as the first path component means repositories from different
/// registries never collide, the mapping is reversible, and container
/// runtimes can be pointed at the mirror with one rule per source registry
/// (for example a `docker.io` mirror endpoint with the rewrite
/// `^(.*)$ → docker.io/$1`). A `:` in the source host becomes `_`
/// (`localhost:5000` → `localhost_5000`), since `:` is not allowed in
/// repository names.
///
/// [`Mirror::map`] overrides the path prefix for one source registry, e.g.
/// `quay.io` → `quay`; an empty prefix places its repositories directly
/// under the namespace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mirror {
    registry: String,
    namespace: Option<String>,
    mappings: Vec<(String, String)>,
}

impl Mirror {
    /// A mirror at `registry` (`host[:port]`).
    pub fn new(registry: &str) -> Result<Self, OciError> {
        if !valid_registry(registry) {
            return Err(OciError::InvalidReference {
                input: registry.to_owned(),
                reason: "bad mirror registry host",
            });
        }
        Ok(Self {
            registry: registry.to_owned(),
            namespace: None,
            mappings: Vec::new(),
        })
    }

    /// Put every mirrored repository under `namespace` (e.g. `mirror`).
    pub fn namespace(mut self, namespace: &str) -> Result<Self, OciError> {
        let ns = namespace.trim_matches('/');
        if !ns.is_empty() && !valid_repository(ns) {
            return Err(OciError::InvalidReference {
                input: namespace.to_owned(),
                reason: "bad mirror namespace",
            });
        }
        self.namespace = (!ns.is_empty()).then(|| ns.to_owned());
        Ok(self)
    }

    /// Use `prefix` instead of the source host for `source_registry`.
    pub fn map(mut self, source_registry: &str, prefix: &str) -> Result<Self, OciError> {
        let p = prefix.trim_matches('/');
        if !p.is_empty() && !valid_repository(p) {
            return Err(OciError::InvalidReference {
                input: prefix.to_owned(),
                reason: "bad mirror path prefix",
            });
        }
        self.mappings.retain(|(s, _)| s != source_registry);
        self.mappings
            .push((source_registry.to_owned(), p.to_owned()));
        Ok(self)
    }

    pub fn registry(&self) -> &str {
        &self.registry
    }

    /// Where `source` lives in the mirror.
    pub fn rewrite(&self, source: &Reference) -> Result<Reference, OciError> {
        let prefix = match self.mappings.iter().find(|(s, _)| *s == source.registry) {
            Some((_, p)) => p.clone(),
            None => source
                .registry
                .to_ascii_lowercase()
                .replace(':', "_")
                .replace(['[', ']'], ""),
        };
        let repository = [
            self.namespace.as_deref(),
            Some(prefix.as_str()),
            Some(&source.repository),
        ]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/");
        if repository.len() > MAX_NAME_LEN || !valid_repository(&repository) {
            return Err(OciError::InvalidReference {
                input: source.to_string(),
                reason: "cannot be mapped onto the mirror; add an explicit mapping for its registry",
            });
        }
        Ok(Reference {
            registry: self.registry.clone(),
            repository,
            tag: source.tag.clone(),
            digest: source.digest.clone(),
        })
    }
}

fn valid_tag(t: &str) -> bool {
    let b = t.as_bytes();
    !b.is_empty()
        && b.len() <= MAX_TAG_LEN
        && (b[0].is_ascii_alphanumeric() || b[0] == b'_')
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
}

fn valid_registry(r: &str) -> bool {
    if r.is_empty() || r.len() > MAX_NAME_LEN {
        return false;
    }
    let (host, port) = if let Some(rest) = r.strip_prefix('[') {
        // [IPv6]:port
        let Some((h, after)) = rest.split_once(']') else {
            return false;
        };
        if h.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        match after {
            "" => return true,
            p => match p.strip_prefix(':') {
                Some(p) => return valid_port(p),
                None => return false,
            },
        }
    } else {
        match r.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (r, None),
        }
    };
    if let Some(p) = port
        && !valid_port(p)
    {
        return false;
    }
    host.split('.').all(|label| {
        let b = label.as_bytes();
        !b.is_empty()
            && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
            && b[0] != b'-'
            && b[b.len() - 1] != b'-'
    })
}

fn valid_port(p: &str) -> bool {
    !p.is_empty() && p.len() <= 5 && p.parse::<u16>().is_ok()
}

/// `component(/component)*`, components `[a-z0-9]+((\.|_|__|-+)[a-z0-9]+)*`.
fn valid_repository(r: &str) -> bool {
    !r.is_empty() && r.len() <= MAX_NAME_LEN && r.split('/').all(valid_component)
}

fn valid_component(c: &str) -> bool {
    let b = c.as_bytes();
    let alnum = |x: u8| x.is_ascii_lowercase() || x.is_ascii_digit();
    if b.is_empty() || !alnum(b[0]) || !alnum(b[b.len() - 1]) {
        return false;
    }
    let mut i = 0;
    while i < b.len() {
        if alnum(b[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && !alnum(b[i]) {
            i += 1;
        }
        let sep = &c[start..i];
        let ok = matches!(sep, "." | "_" | "__") || sep.bytes().all(|x| x == b'-');
        if !ok {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: &str = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    #[test]
    #[allow(clippy::type_complexity)]
    fn parse_table() {
        let d = || Some(D.to_owned());
        let cases: &[(&str, &str, &str, Option<&str>, Option<String>)] = &[
            ("nginx", "docker.io", "library/nginx", Some("latest"), None),
            (
                "nginx:1.27",
                "docker.io",
                "library/nginx",
                Some("1.27"),
                None,
            ),
            (
                "library/nginx",
                "docker.io",
                "library/nginx",
                Some("latest"),
                None,
            ),
            (
                "bitnami/redis:7",
                "docker.io",
                "bitnami/redis",
                Some("7"),
                None,
            ),
            (
                "docker.io/nginx",
                "docker.io",
                "library/nginx",
                Some("latest"),
                None,
            ),
            (
                "index.docker.io/nginx",
                "docker.io",
                "library/nginx",
                Some("latest"),
                None,
            ),
            ("ghcr.io/a/b/c:v1", "ghcr.io", "a/b/c", Some("v1"), None),
            ("localhost/x", "localhost", "x", Some("latest"), None),
            ("localhost:5000/x:1", "localhost:5000", "x", Some("1"), None),
            (
                "registry.local:9000/a/b:1.0",
                "registry.local:9000",
                "a/b",
                Some("1.0"),
                None,
            ),
            (
                "10.0.0.1:5000/a__b/c-d.e",
                "10.0.0.1:5000",
                "a__b/c-d.e",
                Some("latest"),
                None,
            ),
            ("[::1]:5000/x", "[::1]:5000", "x", Some("latest"), None),
            (
                "oci://ghcr.io/x/chart:1.0.0",
                "ghcr.io",
                "x/chart",
                Some("1.0.0"),
                None,
            ),
        ];
        for (input, reg, repo, tag, digest) in cases {
            let r = Reference::parse(input).unwrap_or_else(|e| panic!("{input}: {e}"));
            assert_eq!(r.registry(), *reg, "{input}");
            assert_eq!(r.repository(), *repo, "{input}");
            assert_eq!(r.tag(), *tag, "{input}");
            assert_eq!(r.digest().map(ToString::to_string), *digest, "{input}");
        }
        let with_digest: &[(String, &str, &str, Option<&str>)] = &[
            (format!("busybox@{D}"), "docker.io", "library/busybox", None),
            (format!("h.io:443/r:t@{D}"), "h.io:443", "r", Some("t")),
            (format!("ghcr.io/x/y@{D}"), "ghcr.io", "x/y", None),
        ];
        for (input, reg, repo, tag) in with_digest {
            let r = Reference::parse(input).unwrap();
            assert_eq!(
                (
                    r.registry(),
                    r.repository(),
                    r.tag(),
                    r.digest().map(ToString::to_string)
                ),
                (*reg, *repo, *tag, d()),
                "{input}"
            );
        }
    }

    #[test]
    fn rejects_invalid() {
        for input in [
            "",
            "Nginx",
            "nginx:",
            "nginx:-x",
            "a//b",
            "a/b/",
            "ghcr.io/a..b",
            "ghcr.io/a/b@sha256:abc",
            "host:99999/x",
            "-host.io/x",
            "ghcr.io/x:tag with space",
            &format!("ghcr.io/x:{}", "t".repeat(129)),
        ] {
            assert!(
                Reference::parse(input).is_err(),
                "{input:?} should be rejected"
            );
        }
    }

    #[test]
    fn display_roundtrips() {
        for s in [
            "docker.io/library/nginx:latest",
            "registry.local:9000/a/b:1",
            &format!("ghcr.io/x/y:1@{D}"),
            &format!("ghcr.io/x/y@{D}"),
        ] {
            let r = Reference::parse(s).unwrap();
            assert_eq!(r.to_string(), s);
            assert_eq!(Reference::parse(&r.to_string()).unwrap(), r);
        }
        let r = Reference::parse("busybox").unwrap();
        assert_eq!(r.api_host(), "registry-1.docker.io");
        assert_eq!(r.manifest_selector(), "latest");
    }

    #[test]
    fn mirror_rewrite() {
        let m = Mirror::new("registry.local:9000").unwrap();
        let cases = [
            (
                "nginx:1.27",
                "registry.local:9000/docker.io/library/nginx:1.27",
            ),
            ("quay.io/a/b:1", "registry.local:9000/quay.io/a/b:1"),
            (
                "localhost:5000/x:1",
                "registry.local:9000/localhost_5000/x:1",
            ),
        ];
        for (src, want) in cases {
            let r = m.rewrite(&Reference::parse(src).unwrap()).unwrap();
            assert_eq!(r.to_string(), want);
        }
        let pinned = Reference::parse(&format!("ghcr.io/x/y:2@{D}")).unwrap();
        assert_eq!(
            m.rewrite(&pinned).unwrap().to_string(),
            format!("registry.local:9000/ghcr.io/x/y:2@{D}")
        );

        let m = m
            .namespace("mirror")
            .unwrap()
            .map("docker.io", "hub")
            .unwrap()
            .map("ghcr.io", "")
            .unwrap();
        let r = m.rewrite(&Reference::parse("nginx").unwrap()).unwrap();
        assert_eq!(
            r.to_string(),
            "registry.local:9000/mirror/hub/library/nginx:latest"
        );
        let r = m
            .rewrite(&Reference::parse("ghcr.io/a/b:1").unwrap())
            .unwrap();
        assert_eq!(r.to_string(), "registry.local:9000/mirror/a/b:1");
        assert!(Mirror::new("bad host").is_err());
        assert!(Mirror::new("r").unwrap().map("x", "Bad").is_err());
    }
}

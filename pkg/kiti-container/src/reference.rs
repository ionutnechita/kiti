// SPDX-License-Identifier: Apache-2.0
//! Minimal image reference splitting, enough to drive the pull/tag/push API.

use crate::error::ContainerError;

/// `repository[:tag|@digest]` split into parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ImageRef<'a> {
    pub(crate) repository: &'a str,
    /// Tag or digest; `None` if the reference had neither.
    pub(crate) tag_or_digest: Option<&'a str>,
    pub(crate) is_digest: bool,
}

impl<'a> ImageRef<'a> {
    pub(crate) fn parse(reference: &'a str) -> Result<Self, ContainerError> {
        let bad = |reason| ContainerError::InvalidReference {
            reference: reference.into(),
            reason,
        };
        if reference.is_empty()
            || reference
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(bad("empty or contains whitespace"));
        }
        let parsed = if let Some((repo, digest)) = reference.split_once('@') {
            if !digest.contains(':') {
                return Err(bad("digest must look like `algorithm:hex`"));
            }
            Self {
                repository: repo,
                tag_or_digest: Some(digest),
                is_digest: true,
            }
        } else {
            // A `:` after the last `/` separates the tag; an earlier one is a
            // registry port (`host:5000/repo`).
            let last_slash = reference.rfind('/').map_or(0, |i| i + 1);
            match reference[last_slash..].rfind(':') {
                Some(i) => Self {
                    repository: &reference[..last_slash + i],
                    tag_or_digest: Some(&reference[last_slash + i + 1..]),
                    is_digest: false,
                },
                None => Self {
                    repository: reference,
                    tag_or_digest: None,
                    is_digest: false,
                },
            }
        };
        if parsed.repository.is_empty() || parsed.repository.ends_with('/') {
            return Err(bad("missing repository"));
        }
        if parsed.tag_or_digest.is_some_and(str::is_empty) {
            return Err(bad("empty tag"));
        }
        Ok(parsed)
    }

    /// Tag or digest to request; defaults to `latest` so that a pull never
    /// fetches every tag of a repository.
    pub(crate) fn tag_or_latest(&self) -> &'a str {
        self.tag_or_digest.unwrap_or("latest")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> (String, Option<String>, bool) {
        let r = ImageRef::parse(s).unwrap();
        (
            r.repository.into(),
            r.tag_or_digest.map(Into::into),
            r.is_digest,
        )
    }

    #[test]
    fn splits_tags_ports_and_digests() {
        assert_eq!(p("busybox"), ("busybox".into(), None, false));
        assert_eq!(
            p("busybox:1.37"),
            ("busybox".into(), Some("1.37".into()), false)
        );
        assert_eq!(p("reg:5000/a/b"), ("reg:5000/a/b".into(), None, false));
        assert_eq!(
            p("reg:5000/a/b:v1"),
            ("reg:5000/a/b".into(), Some("v1".into()), false)
        );
        assert_eq!(
            p("a/b@sha256:abc"),
            ("a/b".into(), Some("sha256:abc".into()), true)
        );
        assert_eq!(
            ImageRef::parse("busybox").unwrap().tag_or_latest(),
            "latest"
        );
    }

    #[test]
    fn rejects_garbage() {
        for bad in ["", "a b", "busybox:", ":tag", "a/b@nodigest", "reg:5000/"] {
            assert!(ImageRef::parse(bad).is_err(), "{bad}");
        }
    }
}

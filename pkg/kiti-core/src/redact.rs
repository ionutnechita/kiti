// SPDX-License-Identifier: Apache-2.0
//! Scrubbing secrets out of text kiti did not write itself: the output of
//! commands it runs (stderr tails, `core.exec` output), error messages of
//! other programs, log lines.
//!
//! Two layers, applied by [`redact`]:
//!
//! 1. **Known values.** Every secret resolved through
//!    [`SecretRef::resolve`](crate::SecretRef::resolve) during this run is
//!    added to a process-wide set (and code that generates or reads secrets
//!    by other means calls [`register`]). The set holds the values as
//!    [`SecretString`]s, zeroized on drop; it is never serialized, printed
//!    or written anywhere: it only answers "does this text contain it?".
//! 2. **Shapes.** Text that looks like a secret whatever its origin: PEM
//!    private key blocks, `password=…` / `token: …` style pairs (including
//!    kubeconfig `client-key-data`), `Bearer`/`Basic` credentials and
//!    passwords in URLs.
//!
//! Redaction is best effort: it cannot recognise a secret it was never
//! told about that has no recognisable shape. It is defence in depth on
//! top of never logging secrets in the first place.

use std::borrow::Cow;
use std::sync::{LazyLock, RwLock};

use regex::{Captures, Regex};
use secrecy::{ExposeSecret, SecretString};

/// What a redacted secret is replaced with.
pub const MASK: &str = "***";

/// Values shorter than this are not registered: replacing every `on` or
/// `42` in a log would destroy it and protect nothing.
pub const MIN_LEN: usize = 4;

/// Lines of a multi-line secret (a PEM key) at least this long are also
/// registered, so a partial echo (a tail cut mid-key) is caught too.
const MIN_LINE_LEN: usize = 16;

static KNOWN: RwLock<Vec<SecretString>> = RwLock::new(Vec::new());

/// Add `secret` to the values [`redact`] replaces, for the rest of the
/// process. Short values (< [`MIN_LEN`] characters) are ignored.
pub fn register(secret: &SecretString) {
    let s = secret.expose_secret();
    let mut add: Vec<&str> = vec![s.trim()];
    if s.contains('\n') {
        add.extend(s.lines().map(str::trim).filter(|l| l.len() >= MIN_LINE_LEN));
    }
    let mut known = KNOWN
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for v in add {
        if v.chars().count() < MIN_LEN || known.iter().any(|k| k.expose_secret() == v) {
            continue;
        }
        known.push(SecretString::from(v.to_owned()));
    }
    // Longest first: a value that contains another is masked whole.
    known.sort_by_key(|k| std::cmp::Reverse(k.expose_secret().len()));
}

struct Shape {
    re: Regex,
    replace: fn(&Captures<'_>) -> String,
}

static SHAPES: LazyLock<Vec<Shape>> = LazyLock::new(|| {
    let re = |s: &str| Regex::new(s).expect("redaction patterns are valid");
    vec![
        // A PEM private key, also one cut off before its END line.
        Shape {
            re: re(
                r"-----BEGIN ([A-Z0-9 ]*)PRIVATE KEY-----(?s:.*?)(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|\z)",
            ),
            replace: |c| format!("-----BEGIN {}PRIVATE KEY----- {MASK}", &c[1]),
        },
        // `password=x`, `token: x`, `"secret": "x"`, `client-key-data: x`,
        // `KITI_REGISTRY_PASSWORD=x`. The separator stays on the line.
        Shape {
            re: re(concat!(
                r#"(?i)(?P<key>[A-Za-z0-9_.-]*(?:password|passwd|passphrase|secret|token|api[_-]?key|"#,
                r#"access[_-]?key|private[_-]?key|client-key-data)["']?)"#,
                r#"(?P<sep>[ \t]*[:=][ \t]*)"#,
                r#"(?P<val>"[^"\n]*"|'[^'\n]*'|[^\s"'\\,;&}\]]+)"#,
            )),
            replace: |c| {
                let v = &c["val"];
                let q = if v.starts_with('"') || v.starts_with('\'') {
                    &v[..1]
                } else {
                    ""
                };
                format!("{}{}{q}{MASK}{q}", &c["key"], &c["sep"])
            },
        },
        // HTTP credentials.
        Shape {
            re: re(r"(?i)\b(?P<scheme>bearer|basic)[ \t]+[A-Za-z0-9._~+/=-]{8,}"),
            replace: |c| format!("{} {MASK}", &c["scheme"]),
        },
        // `scheme://user:password@host`.
        Shape {
            re: re(r"(?P<pre>[a-zA-Z][a-zA-Z0-9+.-]*://[^\s:/@]+:)[^\s@/]+@"),
            replace: |c| format!("{}{MASK}@", &c["pre"]),
        },
    ]
});

/// `text` with every registered secret and every secret-shaped fragment
/// replaced by [`MASK`]. Borrows when nothing matched.
pub fn redact(text: &str) -> Cow<'_, str> {
    let mut out = Cow::Borrowed(text);
    {
        let known = KNOWN
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for k in known.iter() {
            let k = k.expose_secret();
            if out.contains(k) {
                out = Cow::Owned(out.replace(k, MASK));
            }
        }
    }
    for shape in SHAPES.iter() {
        if let Cow::Owned(s) = shape.re.replace_all(&out, shape.replace) {
            out = Cow::Owned(s);
        }
    }
    out
}

/// [`redact`] every string inside `v` (keys stay). Use this rather than
/// redacting serialized JSON, whose escapes the patterns cannot see.
pub fn redact_json(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::String(s) => {
            if let Cow::Owned(r) = redact(s) {
                *s = r;
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(redact_json),
        serde_json::Value::Object(map) => map.values_mut().for_each(redact_json),
        _ => {}
    }
}

/// [`redact`] into an owned `String`.
pub fn redact_owned(text: String) -> String {
    match redact(&text) {
        Cow::Borrowed(_) => text,
        Cow::Owned(s) => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(s: &str) -> String {
        redact(s).into_owned()
    }

    #[test]
    fn registered_values_are_masked_everywhere() {
        register(&SecretString::from("Zq8-kiti-test-pw-1".to_owned()));
        assert_eq!(
            r("login failed for admin:Zq8-kiti-test-pw-1 (Zq8-kiti-test-pw-1)"),
            "login failed for admin:*** (***)"
        );
        // Short values are not registered.
        register(&SecretString::from("ab".to_owned()));
        assert_eq!(r("tab stab"), "tab stab");
    }

    #[test]
    fn lines_of_a_registered_key_are_masked_alone() {
        let key = "-----BEGIN OPENSSH PRIVATE KEY-----\n\
                   b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAKITITEST1\n\
                   QyNTUxOQAAACDkitiunittestlinetwoAAAAAAAAAAAAAAAAAAAAA\n\
                   -----END OPENSSH PRIVATE KEY-----";
        register(&SecretString::from(key.to_owned()));
        // A tail that starts mid-key: no BEGIN line to recognise.
        let out = r("…QyNTUxOQAAACDkitiunittestlinetwoAAAAAAAAAAAAAAAAAAAAA\nexit 1");
        assert!(!out.contains("kitiunittest"), "{out}");
    }

    #[test]
    fn pem_private_keys() {
        let text = "error: bad config\n-----BEGIN RSA PRIVATE KEY-----\n\
                    MHcCAQEEIBkg4LVWM9nuwNSk3yByxZpYRTBnVJk5oOfAgUr7aGvMoAoGCCqGSM49\n\
                    -----END RSA PRIVATE KEY-----\nnext line";
        let out = r(text);
        assert!(!out.contains("MHcCAQEE"), "{out}");
        assert!(out.contains("-----BEGIN RSA PRIVATE KEY----- ***"), "{out}");
        assert!(out.ends_with("next line"), "{out}");
        // Cut off before END.
        let out = r("-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEF");
        assert!(!out.contains("MIIEvQ"), "{out}");
        // Certificates are public and stay.
        let cert = "-----BEGIN CERTIFICATE-----\nMIIBszCCAVmg\n-----END CERTIFICATE-----";
        assert_eq!(r(cert), cert);
    }

    #[test]
    fn key_value_pairs() {
        let cases = [
            (
                "users:\n- name: a\n  user:\n    client-key-data: LS0tLS1CRUdJTiBFQyBQUklWQVRF\n",
                "    client-key-data: ***\n",
            ),
            (
                "KITI_REGISTRY_PASSWORD=hunter2hunter2 kiti init",
                "KITI_REGISTRY_PASSWORD=*** kiti init",
            ),
            (
                "curl 'https://x/?user=a&password=s3cr3t&x=1'",
                "password=***&x=1",
            ),
            (
                r#"{"token": "eyJhbGciOiJSUzI1NiJ9.e30.sig", "ok": true}"#,
                r#"{"token": "***", "ok": true}"#,
            ),
            ("token: K10abc::server:0123456789abcdef", "token: ***"),
            ("--set adminPassword='p4ss w0rd'", "adminPassword='***'"),
            (
                "aws_secret_access_key = wJalrXUtnFEMI/K7MDENG",
                "aws_secret_access_key = ***",
            ),
        ];
        for (input, want) in cases {
            let out = r(input);
            assert!(out.contains(want), "{input:?} -> {out:?}");
        }
        // Not a pair: nothing to hide.
        for keep in [
            "no secret found in namespace kube-system",
            "kubectl get secret -n kiti",
            "token:\n  next: line",
        ] {
            assert_eq!(r(keep), keep);
        }
    }

    #[test]
    fn http_credentials_and_urls() {
        assert_eq!(
            r("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig"),
            "Authorization: Bearer ***"
        );
        assert_eq!(r("Basic YWRtaW46aHVudGVyMg=="), "Basic ***");
        assert_eq!(
            r("fatal: https://bob:gh_pat_123@git.example/x.git not found"),
            "fatal: https://bob:***@git.example/x.git not found"
        );
        assert_eq!(
            r("see https://example.com/a:b"),
            "see https://example.com/a:b"
        );
    }

    #[test]
    fn json_stays_valid() {
        let mut v = serde_json::json!({
            "detail": "`sh -euc echo \"token: abcdefgh123\" >&2` failed:\n-----BEGIN PRIVATE KEY-----\nMIIEv\n-----END PRIVATE KEY-----",
            "n": [1, {"password": "plain"}],
        });
        redact_json(&mut v);
        let text = v.to_string();
        assert!(
            !text.contains("abcdefgh123") && !text.contains("MIIEv"),
            "{text}"
        );
        assert_eq!(
            v["n"][1]["password"], "plain",
            "values without a shape stay"
        );
        // The text form does not eat an escaped quote either.
        assert_eq!(r(r#"x \"token: abc12345\" y"#), r#"x \"token: ***\" y"#);
    }

    #[test]
    fn untouched_text_is_borrowed() {
        assert!(matches!(redact("all good"), Cow::Borrowed(_)));
    }
}

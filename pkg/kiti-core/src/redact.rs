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
    // Every copy made here is a `SecretString`, zeroized on drop.
    let mut add: Vec<SecretString> = vec![SecretString::from(s.trim())];
    if s.contains('\n') {
        add.extend(
            s.lines()
                .map(str::trim)
                .filter(|l| l.len() >= MIN_LINE_LEN)
                .map(SecretString::from),
        );
    }
    // The escaped forms too: tracing formats string fields with `Debug`
    // and JSON quotes strings, so a value with a quote, a backslash or a
    // newline would not be found as is.
    let escaped: Vec<SecretString> = add
        .iter()
        .flat_map(|v| {
            let v = v.expose_secret();
            [
                SecretString::from(format!("{v:?}")),
                SecretString::from(serde_json::to_string(v).unwrap_or_default()),
            ]
        })
        .filter_map(|e| {
            let e = e.expose_secret();
            let inner = e.strip_prefix('"')?.strip_suffix('"')?;
            Some(SecretString::from(inner))
        })
        .collect();
    add.extend(escaped);
    let mut known = KNOWN
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for v in add {
        let e = v.expose_secret();
        if e.chars().count() < MIN_LEN || known.iter().any(|k| k.expose_secret() == e) {
            continue;
        }
        known.push(v);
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
                r#"(?P<bytes>[ \t]+bytes\b)?"#,
            )),
            replace: |c| {
                let v = &c["val"];
                let bytes = c.name("bytes").map_or("", |m| m.as_str());
                if not_a_secret(&c["key"], v, !bytes.is_empty()) {
                    return c[0].to_owned();
                }
                let q = if v.starts_with('"') || v.starts_with('\'') {
                    &v[..1]
                } else {
                    ""
                };
                format!("{}{}{q}{MASK}{q}{bytes}", &c["key"], &c["sep"])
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

/// Whether the `key`/`val` pair the key-value shape matched is plainly
/// not a secret: a flag (`automountServiceAccountToken: false`), an empty
/// or placeholder value (`<none>`, `${VAR}`, `{{ .x }}`), a nested object
/// (`secret: {name: x}`), a size (`kubectl describe secret`'s
/// `password:  16 bytes`) or `kubectl describe`'s `Secret:` column, which
/// names a Secret object.
fn not_a_secret(key: &str, val: &str, bytes: bool) -> bool {
    let inner = val.trim_matches(|c| c == '"' || c == '\'');
    key == "Secret"
        || (bytes && val.bytes().all(|b| b.is_ascii_digit()))
        || inner.is_empty()
        || inner == MASK
        || ["true", "false", "null", "none", "~"]
            .iter()
            .any(|w| inner.eq_ignore_ascii_case(w))
        || (inner.starts_with('<') && inner.ends_with('>'))
        || ["{", "[", "${", "$("].iter().any(|p| inner.starts_with(p))
}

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

/// `v` as pretty-printed JSON with every string value [`redact`]ed (object
/// keys stay), fields in the order the type serializes them. Use this
/// rather than redacting serialized JSON, whose escapes the patterns
/// cannot see.
pub fn to_json_pretty<T: serde::Serialize + ?Sized>(v: &T) -> serde_json::Result<String> {
    let mut out = Vec::new();
    let fmt = RedactingFormatter {
        inner: serde_json::ser::PrettyFormatter::new(),
        in_key: false,
        buf: None,
    };
    v.serialize(&mut serde_json::Serializer::with_formatter(&mut out, fmt))?;
    Ok(String::from_utf8(out).expect("serde_json writes UTF-8"))
}

/// A pretty formatter that collects each string value, unescaped, and
/// writes it redacted when it ends.
struct RedactingFormatter<'a> {
    inner: serde_json::ser::PrettyFormatter<'a>,
    /// Between `begin_object_key` and `end_object_key`: written as is.
    in_key: bool,
    /// The string value being collected.
    buf: Option<String>,
}

/// Delegates `fn name(&mut self, w[, arg])` to the inner formatter.
macro_rules! delegate {
    ($($name:ident $(($arg:ident: $ty:ty))?),* $(,)?) => {$(
        fn $name<W: ?Sized + std::io::Write>(
            &mut self,
            w: &mut W,
            $($arg: $ty)?
        ) -> std::io::Result<()> {
            self.inner.$name(w, $($arg)?)
        }
    )*};
}

impl serde_json::ser::Formatter for RedactingFormatter<'_> {
    delegate!(
        begin_array,
        end_array,
        begin_array_value(first: bool),
        end_array_value,
        begin_object,
        end_object,
        begin_object_value,
        end_object_value,
    );

    fn begin_object_key<W: ?Sized + std::io::Write>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> std::io::Result<()> {
        self.in_key = true;
        self.inner.begin_object_key(w, first)
    }

    fn end_object_key<W: ?Sized + std::io::Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        self.in_key = false;
        self.inner.end_object_key(w)
    }

    fn begin_string<W: ?Sized + std::io::Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        if self.in_key {
            return self.inner.begin_string(w);
        }
        self.buf = Some(String::new());
        Ok(())
    }

    fn write_string_fragment<W: ?Sized + std::io::Write>(
        &mut self,
        w: &mut W,
        fragment: &str,
    ) -> std::io::Result<()> {
        match &mut self.buf {
            Some(b) => {
                b.push_str(fragment);
                Ok(())
            }
            None => self.inner.write_string_fragment(w, fragment),
        }
    }

    fn write_char_escape<W: ?Sized + std::io::Write>(
        &mut self,
        w: &mut W,
        escape: serde_json::ser::CharEscape,
    ) -> std::io::Result<()> {
        use serde_json::ser::CharEscape as E;
        let Some(b) = &mut self.buf else {
            return self.inner.write_char_escape(w, escape);
        };
        b.push(match escape {
            E::Quote => '"',
            E::ReverseSolidus => '\\',
            E::Solidus => '/',
            E::Backspace => '\u{8}',
            E::FormFeed => '\u{c}',
            E::LineFeed => '\n',
            E::CarriageReturn => '\r',
            E::Tab => '\t',
            E::AsciiControl(c) => char::from(c),
        });
        Ok(())
    }

    fn end_string<W: ?Sized + std::io::Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        let Some(b) = self.buf.take() else {
            return self.inner.end_string(w);
        };
        let quoted = serde_json::to_string(&*redact(&b)).map_err(std::io::Error::other)?;
        w.write_all(quoted.as_bytes())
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
        let v = serde_json::json!({
            "detail": "`sh -euc echo \"token: abcdefgh123\" >&2` failed:\n-----BEGIN PRIVATE KEY-----\nMIIEv\n-----END PRIVATE KEY-----",
            "n": [1, {"password": "plain"}],
        });
        let text = to_json_pretty(&v).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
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
    fn json_keeps_field_order() {
        #[derive(serde::Serialize)]
        struct Step {
            zeta: &'static str,
            alpha: Vec<String>,
            ids: std::collections::BTreeMap<u32, bool>,
            #[serde(rename = "password: x")]
            n: Option<u8>,
        }
        register(&SecretString::from("kiti-json-order-pw-7".to_owned()));
        let v = Step {
            zeta: "ok \"quoted\" \\ tab\t",
            alpha: vec![
                "login kiti-json-order-pw-7".into(),
                "stderr:\ntoken: abc12345\n".into(),
            ],
            ids: [(2, true)].into(),
            n: None,
        };
        let text = to_json_pretty(&v).unwrap();
        let (z, a, i) = (
            text.find("\"zeta\"").unwrap(),
            text.find("\"alpha\"").unwrap(),
            text.find("\"ids\"").unwrap(),
        );
        assert!(z < a && a < i, "{text}");
        assert!(text.contains("\"password: x\": null"), "keys stay: {text}");
        let back: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(back["zeta"], "ok \"quoted\" \\ tab\t");
        assert_eq!(back["alpha"][0], "login ***");
        assert_eq!(back["alpha"][1], "stderr:\ntoken: ***\n");
        assert_eq!(back["ids"]["2"], true);
        // Same layout as serde_json's own pretty printer.
        let plain =
            serde_json::to_string_pretty(&serde_json::json!({"a": [1, {"b": "c"}], "d": {}}))
                .unwrap();
        assert_eq!(
            to_json_pretty(&serde_json::json!({"a": [1, {"b": "c"}], "d": {}})).unwrap(),
            plain
        );
    }

    #[test]
    fn escaped_forms_of_registered_values() {
        register(&SecretString::from(r#"kiti"esc\pw-9"#.to_owned()));
        // As tracing's `Debug` field formatting and JSON write it.
        assert_eq!(
            r(r#"stderr="login kiti\"esc\\pw-9 bad""#),
            r#"stderr="login *** bad""#
        );
    }

    #[test]
    fn plain_values_after_secret_words_stay() {
        for keep in [
            "automountServiceAccountToken: false",
            "Secret:      kiti-registry-tls",
            "password:  16 bytes",
            "tokenSecret: <none>",
            "secret: {name: harbor-admin}",
            "password: ${HARBOR_PW}",
            "token: \"\"",
            "client-key-data: null",
        ] {
            assert_eq!(r(keep), keep);
        }
        // A real value next to such a word is still masked.
        assert_eq!(r("secret: kiti-registry-tls"), "secret: ***");
        assert_eq!(r("password:  hunter22 bytes"), "password:  *** bytes");
        assert_eq!(r("token: <abc"), "token: ***");
    }

    #[test]
    fn untouched_text_is_borrowed() {
        assert!(matches!(redact("all good"), Cow::Borrowed(_)));
    }
}

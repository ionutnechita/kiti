// SPDX-License-Identifier: Apache-2.0
//! Secret references.
//!
//! Configuration never carries secrets directly unless the user insists
//! (`value:`, which validation flags). Instead it carries a [`SecretRef`]
//! that is resolved at the moment of use into a [`SecretString`], which
//! is zeroized on drop and never printed by `Debug`.

use std::fmt;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use secrecy::SecretString;
use serde::{Deserialize, Serialize, Serializer};

/// Where to obtain a secret.
///
/// ```yaml
/// password: { env: KITI_REGISTRY_PASSWORD }
/// key:      { file: /home/me/.ssh/id_ed25519 }
/// token:    { value: "inline — discouraged" }
/// ```
#[derive(Clone, PartialEq, Eq, JsonSchema)]
#[schemars(rename_all = "lowercase", deny_unknown_fields)]
pub enum SecretRef {
    /// Read from an environment variable.
    Env(String),
    /// Read from a file. Relative paths are resolved against the directory
    /// of the top-level kit file. One trailing newline is stripped.
    File(PathBuf),
    /// Inline value. Discouraged: it ends up in version control.
    Value(String),
}

/// Wire form: a map with exactly one of `env`, `file`, `value`. Parsed
/// explicitly because YAML libraries disagree on map-form enums.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretRefRepr {
    env: Option<String>,
    file: Option<PathBuf>,
    value: Option<String>,
}

impl TryFrom<SecretRefRepr> for SecretRef {
    type Error = &'static str;

    fn try_from(r: SecretRefRepr) -> Result<Self, Self::Error> {
        match (r.env, r.file, r.value) {
            (Some(e), None, None) => Ok(Self::Env(e)),
            (None, Some(f), None) => Ok(Self::File(f)),
            (None, None, Some(v)) => Ok(Self::Value(v)),
            _ => Err("a secret reference needs exactly one of `env`, `file` or `value`"),
        }
    }
}

impl<'de> Deserialize<'de> for SecretRef {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        SecretRefRepr::deserialize(d)?
            .try_into()
            .map_err(serde::de::Error::custom)
    }
}

/// Errors resolving a [`SecretRef`].
#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum SecretError {
    #[error("environment variable `{0}` is not set")]
    #[diagnostic(code(kiti::secret::env_missing))]
    EnvMissing(String),

    #[error("cannot read secret file `{}`", path.display())]
    #[diagnostic(code(kiti::secret::file))]
    File {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("secret {0} is empty")]
    #[diagnostic(code(kiti::secret::empty))]
    Empty(String),
}

impl SecretRef {
    /// True for inline values, which validation reports as a warning.
    pub fn is_inline(&self) -> bool {
        matches!(self, Self::Value(_))
    }

    /// Resolve the reference. `base` is the directory relative file paths
    /// are resolved against. The value is added to the
    /// [redaction set](crate::redact) of this process.
    pub fn resolve(&self, base: &Path) -> Result<SecretString, SecretError> {
        let raw = match self {
            Self::Env(name) => {
                std::env::var(name).map_err(|_| SecretError::EnvMissing(name.clone()))?
            }
            Self::File(p) => {
                let path = if p.is_absolute() {
                    p.clone()
                } else {
                    base.join(p)
                };
                let mut s = std::fs::read_to_string(&path).map_err(|source| SecretError::File {
                    path: path.clone(),
                    source,
                })?;
                if s.ends_with('\n') {
                    s.pop();
                    if s.ends_with('\r') {
                        s.pop();
                    }
                }
                s
            }
            Self::Value(v) => v.clone(),
        };
        if raw.is_empty() {
            return Err(SecretError::Empty(self.to_string()));
        }
        let secret = SecretString::from(raw);
        crate::redact::register(&secret);
        Ok(secret)
    }
}

/// Human description that never reveals an inline value.
impl fmt::Display for SecretRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Env(n) => write!(f, "env:{n}"),
            Self::File(p) => write!(f, "file:{}", p.display()),
            Self::Value(_) => f.write_str("value:***"),
        }
    }
}

impl fmt::Debug for SecretRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretRef({self})")
    }
}

/// Serialization redacts inline values, so rendering a kit never leaks them.
impl Serialize for SecretRef {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(Some(1))?;
        match self {
            Self::Env(n) => m.serialize_entry("env", n)?,
            Self::File(p) => m.serialize_entry("file", p)?,
            Self::Value(_) => m.serialize_entry("value", "***")?,
        }
        m.end()
    }
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret;

    use super::*;

    #[test]
    fn parses_all_forms() {
        let e: SecretRef = serde_norway::from_str("env: FOO").unwrap();
        assert_eq!(e, SecretRef::Env("FOO".into()));
        let f: SecretRef = serde_norway::from_str("file: k").unwrap();
        assert_eq!(f, SecretRef::File("k".into()));
        let v: SecretRef = serde_norway::from_str("value: s3cr3t").unwrap();
        assert!(v.is_inline());
        assert!(serde_norway::from_str::<SecretRef>("vault: x").is_err());
        assert!(serde_norway::from_str::<SecretRef>("{env: A, file: b}").is_err());
        assert!(serde_norway::from_str::<SecretRef>("{}").is_err());
    }

    #[test]
    fn schema_is_one_of_single_keys() {
        let s = serde_json::to_string(&schemars::schema_for!(SecretRef)).unwrap();
        assert!(s.contains("oneOf") && s.contains("\"env\""), "{s}");
    }

    #[test]
    fn never_leaks_inline_value() {
        let v = SecretRef::Value("s3cr3t".into());
        assert!(!format!("{v:?} {v}").contains("s3cr3t"));
        assert!(!serde_norway::to_string(&v).unwrap().contains("s3cr3t"));
    }

    #[test]
    fn resolves_file_relative_and_strips_newline() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("pw"), "hunter2\n").unwrap();
        let s = SecretRef::File("pw".into()).resolve(dir.path()).unwrap();
        assert_eq!(s.expose_secret(), "hunter2");
    }

    #[test]
    fn empty_and_missing_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("e"), "\n").unwrap();
        assert!(matches!(
            SecretRef::File("e".into()).resolve(dir.path()),
            Err(SecretError::Empty(_))
        ));
        assert!(matches!(
            SecretRef::Env("KITI_TEST_SURELY_UNSET_9F3".into()).resolve(dir.path()),
            Err(SecretError::EnvMissing(_))
        ));
    }
}

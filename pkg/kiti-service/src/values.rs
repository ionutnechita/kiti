// SPDX-License-Identifier: Apache-2.0
//! Secret placeholders in service values (`{kitiSecret: <ref>}`).
//!
//! Resolved values exist only in memory while a service is rendered for
//! `deploy`; `build` renders with a fixed placeholder string instead, so
//! nothing it produces or caches holds a secret.

use std::path::Path;

use kiti_api::v1alpha1::value_secret;
use secrecy::ExposeSecret as _;
use serde_json::Value;

use crate::ServiceError;

/// What a secret placeholder renders as at build time.
pub const BUILD_PLACEHOLDER: &str = "kiti-secret-placeholder";

/// Whether `v` contains a secret placeholder.
pub fn has_secrets(v: &Value) -> bool {
    match v {
        Value::Object(m) => value_secret(v).is_some() || m.values().any(has_secrets),
        Value::Array(a) => a.iter().any(has_secrets),
        _ => false,
    }
}

/// `v` with every placeholder replaced by [`BUILD_PLACEHOLDER`].
pub fn with_placeholders(v: &Value) -> Value {
    map(v, "", &mut |_, _| Ok(Value::from(BUILD_PLACEHOLDER))).expect("infallible")
}

/// `v` with every placeholder replaced by its secret (a string), read now.
/// `base` is where relative `file:` references resolve.
pub fn with_secrets(service: &str, v: &Value, base: &Path) -> Result<Value, ServiceError> {
    map(v, "", &mut |path, r| {
        let r = r.map_err(|message| ServiceError::ValuesSecret {
            service: service.to_owned(),
            path: path.to_owned(),
            message,
        })?;
        let s = r.resolve(base).map_err(|e| ServiceError::ValuesSecret {
            service: service.to_owned(),
            path: path.to_owned(),
            message: e.to_string(),
        })?;
        Ok(Value::from(s.expose_secret()))
    })
}

type Replace<'a> =
    dyn FnMut(&str, Result<kiti_core::SecretRef, String>) -> Result<Value, ServiceError> + 'a;

fn map(v: &Value, path: &str, f: &mut Replace<'_>) -> Result<Value, ServiceError> {
    if let Some(r) = value_secret(v) {
        return f(path, r);
    }
    Ok(match v {
        Value::Object(m) => {
            let mut out = serde_json::Map::with_capacity(m.len());
            for (k, x) in m {
                let p = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                out.insert(k.clone(), map(x, &p, f)?);
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(
            a.iter()
                .enumerate()
                .map(|(i, x)| map(x, &format!("{path}[{i}]"), f))
                .collect::<Result<_, _>>()?,
        ),
        other => other.clone(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn replaces_placeholders_only_at_deploy() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("pw"), "hunter2\n").unwrap();
        let v = json!({
            "admin": {"password": {"kitiSecret": {"file": "pw"}}},
            "list": [1, {"kitiSecret": {"value": "inline"}}],
            "plain": {"secret": {"name": "x"}},
        });
        assert!(has_secrets(&v));
        assert!(!has_secrets(&v["plain"]));
        let b = with_placeholders(&v);
        assert_eq!(b["admin"]["password"], BUILD_PLACEHOLDER);
        assert_eq!(b["list"][1], BUILD_PLACEHOLDER);
        assert_eq!(b["plain"], v["plain"]);
        assert!(!b.to_string().contains("hunter2"));

        let d = with_secrets("svc", &v, dir.path()).unwrap();
        assert_eq!(d["admin"]["password"], "hunter2");
        assert_eq!(d["list"], json!([1, "inline"]));
    }

    #[test]
    fn reports_where_a_secret_is_missing() {
        let v = json!({"a": [{"kitiSecret": {"env": "KITI_TEST_UNSET_77Q"}}]});
        let e = with_secrets("svc", &v, Path::new("/")).unwrap_err();
        assert!(e.to_string().contains("a[0]"), "{e}");
        let v = json!({"a": {"kitiSecret": {"vault": "x"}}});
        assert!(with_secrets("svc", &v, Path::new("/")).is_err());
    }
}

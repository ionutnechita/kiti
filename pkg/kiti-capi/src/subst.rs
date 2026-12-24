// SPDX-License-Identifier: Apache-2.0
//! clusterctl-style variable substitution in provider manifests.

use std::collections::{BTreeMap, BTreeSet};

/// Replace `${NAME}`, `${NAME:=default}`, `${NAME:-default}`,
/// `${NAME=default}` and `${NAME-default}` with `vars[NAME]`, else the
/// default. The `:` forms also use the default for an empty value. Text
/// that is not such a reference (`$1`, `${lower%x}`) is kept. Returns the
/// names used without a value or default as the error.
pub fn substitute(text: &str, vars: &BTreeMap<String, String>) -> Result<String, BTreeSet<String>> {
    let mut out = String::with_capacity(text.len());
    let mut missing = BTreeSet::new();
    let mut rest = text;
    while let Some(at) = rest.find("${") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let Some((r, used)) = parse(after) else {
            out.push_str("${");
            rest = after;
            continue;
        };
        match (vars.get(r.name), r.default) {
            (Some(v), Some((true, d))) if v.is_empty() => out.push_str(d),
            (Some(v), _) => out.push_str(v),
            (None, Some((_, d))) => out.push_str(d),
            (None, None) => {
                missing.insert(r.name.to_owned());
            }
        }
        rest = &after[used..];
    }
    out.push_str(rest);
    if missing.is_empty() {
        Ok(out)
    } else {
        Err(missing)
    }
}

struct Ref<'a> {
    name: &'a str,
    /// (applies to empty values, default text)
    default: Option<(bool, &'a str)>,
}

/// Parse `NAME[op default]}`; returns the reference and the bytes used,
/// closing brace included.
fn parse(s: &str) -> Option<(Ref<'_>, usize)> {
    let name_len = s
        .bytes()
        .position(|b| !(b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'))?;
    if name_len == 0 || s.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    let name = &s[..name_len];
    let tail = &s[name_len..];
    if tail.starts_with('}') {
        return Some((
            Ref {
                name,
                default: None,
            },
            name_len + 1,
        ));
    }
    let (on_empty, op_len) = if tail.starts_with(":=") || tail.starts_with(":-") {
        (true, 2)
    } else if tail.starts_with('=') || tail.starts_with('-') {
        (false, 1)
    } else {
        return None;
    };
    let body = &tail[op_len..];
    let end = body.find('}')?;
    let default = &body[..end];
    if default.contains("${") {
        return None;
    }
    Some((
        Ref {
            name,
            default: Some((on_empty, default)),
        },
        name_len + op_len + end + 1,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(kv: &[(&str, &str)]) -> BTreeMap<String, String> {
        kv.iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn values_and_defaults() {
        let v = vars(&[("A", "1"), ("EMPTY", "")]);
        assert_eq!(substitute("x=${A}", &v).unwrap(), "x=1");
        assert_eq!(substitute("${A:=9} ${B:=9}", &v).unwrap(), "1 9");
        assert_eq!(substitute("${B:-:8443}", &v).unwrap(), ":8443");
        assert_eq!(substitute("${EMPTY:=d}|${EMPTY=d}", &v).unwrap(), "d|");
        assert_eq!(substitute("${C:='false'}", &v).unwrap(), "'false'");
        assert_eq!(substitute("${D:=}", &v).unwrap(), "");
    }

    #[test]
    fn other_dollars_are_kept() {
        let v = vars(&[]);
        for s in ["$1 $$ ${lower} ${A%b} ${1X} $", "^(.*)$", "${", "${OPEN"] {
            assert_eq!(substitute(s, &v).unwrap(), s);
        }
    }

    #[test]
    fn missing_names_are_reported() {
        let err = substitute("${A} ${B:=x} ${C} ${A}", &vars(&[])).unwrap_err();
        assert_eq!(err.into_iter().collect::<Vec<_>>(), ["A", "C"]);
    }
}

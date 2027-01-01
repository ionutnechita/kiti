// SPDX-License-Identifier: Apache-2.0
//! `toToml`: TOML encoding in the style of the `BurntSushi/toml` encoder.

use std::fmt::Write as _;

use kiti_gotmpl::Value;

fn is_table(v: &Value) -> bool {
    matches!(v.resolved(), Value::Map(_))
}

fn is_table_array(v: &Value) -> bool {
    match v.resolved() {
        Value::List(ref l) => !l.is_empty() && l.iter().all(is_table),
        _ => false,
    }
}

fn quote_key(k: &str) -> String {
    if !k.is_empty()
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        k.to_string()
    } else {
        quote(k)
    }
}

fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn scalar(v: &Value) -> Result<String, String> {
    let Some(_level) = kiti_gotmpl::nesting::enter() else {
        return Err("toml: exceeded max depth".into());
    };
    Ok(match v.resolved() {
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => {
            if f.is_nan() {
                "nan".into()
            } else if f.is_infinite() {
                if f > 0.0 { "inf".into() } else { "-inf".into() }
            } else {
                let s = kiti_gotmpl::gofmt::format_float(f, 'f', None);
                if s.contains('.') { s } else { format!("{s}.0") }
            }
        }
        Value::String(ref s) => quote(s),
        Value::List(ref l) => {
            let items: Vec<String> = l
                .iter()
                .filter(|v| !v.is_nil())
                .map(scalar)
                .collect::<Result<_, _>>()?;
            format!("[{}]", items.join(", "))
        }
        Value::Map(_) => return Err("toml: cannot encode a table inside an array".into()),
        Value::Nil | Value::Object(_) => return Err("toml: cannot encode a nil value".into()),
    })
}

struct Enc {
    out: String,
}

impl Enc {
    fn newline(&mut self) {
        if !self.out.is_empty() {
            self.out.push('\n');
        }
    }

    fn indent(key: &[String]) -> String {
        "  ".repeat(key.len().saturating_sub(1))
    }

    fn key_str(key: &[String]) -> String {
        key.iter()
            .map(|k| quote_key(k))
            .collect::<Vec<_>>()
            .join(".")
    }

    fn map(&mut self, key: &[String], v: &Value) -> Result<(), String> {
        let Some(_level) = kiti_gotmpl::nesting::enter() else {
            return Err("toml: exceeded max depth".into());
        };
        let Value::Map(ref m) = v.resolved() else {
            return Ok(());
        };
        let entries: Vec<(String, Value)> = m
            .borrow()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (k, v) in &entries {
            if v.is_nil() || is_table(v) || is_table_array(v) {
                continue;
            }
            let mut sub = key.to_vec();
            sub.push(k.clone());
            let _ = write!(
                self.out,
                "{}{} = {}",
                Self::indent(&sub),
                quote_key(k),
                scalar(v)?
            );
            self.newline();
        }
        for (k, v) in &entries {
            let mut sub = key.to_vec();
            sub.push(k.clone());
            if is_table(v) {
                if sub.len() == 1 {
                    self.newline();
                }
                let _ = write!(self.out, "{}[{}]", Self::indent(&sub), Self::key_str(&sub));
                self.newline();
                self.map(&sub, v)?;
            } else if is_table_array(v) {
                let Value::List(ref l) = v.resolved() else {
                    continue;
                };
                for item in l.iter() {
                    self.newline();
                    let _ = write!(
                        self.out,
                        "{}[[{}]]",
                        Self::indent(&sub),
                        Self::key_str(&sub)
                    );
                    self.newline();
                    self.map(&sub, item)?;
                }
            }
        }
        Ok(())
    }
}

/// Encode a map as TOML; errors are returned as messages, as Helm does.
pub(crate) fn to_toml(v: &Value) -> String {
    if !is_table(v) {
        return "toml: top-level values must be Go maps or structs".into();
    }
    let mut e = Enc { out: String::new() };
    match e.map(&[], v) {
        Ok(()) => e.out,
        Err(m) => m,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_tables() {
        let v = crate::yaml::from_yaml("a: 1\nb:\n  c: x\n  d:\n    e: true\nl: [1, 2]\n").unwrap();
        assert_eq!(
            to_toml(&v),
            "a = 1.0\nl = [1.0, 2.0]\n\n[b]\n  c = \"x\"\n  [b.d]\n    e = true\n"
        );
    }
}

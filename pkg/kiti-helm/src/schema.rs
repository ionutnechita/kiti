// SPDX-License-Identifier: Apache-2.0
//! `values.schema.json` validation: the JSON Schema keywords charts use
//! (drafts 4 to 2020-12). Unknown keywords, `format` and remote `$ref`s are
//! ignored, so a schema can only reject values for reasons it states.

use std::collections::HashSet;

use regex::Regex;
use serde_json::Value as J;

/// One violation: a JSON pointer into the values and a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Violation {
    pub path: String,
    pub message: String,
}

struct Validator<'s> {
    root: &'s J,
    out: Vec<Violation>,
    depth: usize,
}

fn type_name(v: &J) -> &'static str {
    match v {
        J::Null => "null",
        J::Bool(_) => "boolean",
        J::Number(n) => {
            if n.as_f64().is_some_and(|f| f.fract() == 0.0) {
                "integer"
            } else {
                "number"
            }
        }
        J::String(_) => "string",
        J::Array(_) => "array",
        J::Object(_) => "object",
    }
}

fn type_matches(want: &str, v: &J) -> bool {
    match want {
        "number" => v.is_number(),
        "integer" => type_name(v) == "integer",
        other => type_name(v) == other,
    }
}

fn num(v: &J) -> Option<f64> {
    v.as_f64()
}

fn json_eq(a: &J, b: &J) -> bool {
    match (a, b) {
        (J::Number(x), J::Number(y)) => x.as_f64() == y.as_f64(),
        (J::Array(x), J::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| json_eq(a, b))
        }
        (J::Object(x), J::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w)))
        }
        _ => a == b,
    }
}

/// Values as the Go validator displays them: strings in single quotes.
fn show(v: &J) -> String {
    match v {
        J::String(s) => format!("'{s}'"),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn quoted_list<'a>(items: impl Iterator<Item = &'a str>) -> String {
    items
        .map(|m| format!("'{m}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn pointer_escape(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}

impl<'s> Validator<'s> {
    fn fail(&mut self, path: &str, message: String) {
        self.out.push(Violation {
            path: path.to_string(),
            message,
        });
    }

    fn resolve(&self, r: &str) -> Option<&'s J> {
        let frag = r.strip_prefix('#')?;
        if frag.is_empty() {
            return Some(self.root);
        }
        let ptr = frag.replace("%25", "%");
        self.root.pointer(&ptr)
    }

    /// Whether `v` is valid against `schema`, without recording errors.
    fn is_valid(&mut self, schema: &'s J, v: &J, path: &str) -> bool {
        let before = self.out.len();
        self.validate(schema, v, path);
        let ok = self.out.len() == before;
        self.out.truncate(before);
        ok
    }

    #[allow(clippy::too_many_lines)]
    fn validate(&mut self, schema: &'s J, v: &J, path: &str) {
        self.depth += 1;
        if self.depth > 256 {
            self.depth -= 1;
            return;
        }
        match schema {
            J::Bool(false) => self.fail(path, "false schema does not allow any value".into()),
            J::Object(s) => {
                if let Some(J::String(r)) = s.get("$ref")
                    && let Some(target) = self.resolve(r)
                {
                    self.validate(target, v, path);
                }
                if let Some(t) = s.get("type") {
                    let ok = match t {
                        J::String(t) => type_matches(t, v),
                        J::Array(ts) => ts
                            .iter()
                            .any(|t| t.as_str().is_some_and(|t| type_matches(t, v))),
                        _ => true,
                    };
                    if !ok {
                        let want = match t {
                            J::Array(ts) => ts
                                .iter()
                                .filter_map(J::as_str)
                                .collect::<Vec<_>>()
                                .join(" or "),
                            other => other.as_str().unwrap_or_default().to_string(),
                        };
                        self.fail(path, format!("got {}, want {want}", type_name(v)));
                    }
                }
                if let Some(J::Array(e)) = s.get("enum")
                    && !e.iter().any(|x| json_eq(x, v))
                {
                    self.fail(
                        path,
                        format!(
                            "value must be one of {}",
                            e.iter().map(show).collect::<Vec<_>>().join(", ")
                        ),
                    );
                }
                if let Some(c) = s.get("const")
                    && !json_eq(c, v)
                {
                    self.fail(path, format!("value must be {}", show(c)));
                }
                if let Some(x) = num(v) {
                    let bound = |k: &str| s.get(k).and_then(num);
                    let excl = |k: &str| s.get(k).and_then(J::as_bool).unwrap_or(false);
                    if let Some(m) = bound("minimum")
                        && (x < m || (excl("exclusiveMinimum") && x <= m))
                    {
                        self.fail(path, format!("must be >= {m} but found {x}"));
                    }
                    if let Some(m) = bound("maximum")
                        && (x > m || (excl("exclusiveMaximum") && x >= m))
                    {
                        self.fail(path, format!("must be <= {m} but found {x}"));
                    }
                    if let Some(m) = bound("exclusiveMinimum")
                        && x <= m
                    {
                        self.fail(path, format!("must be > {m} but found {x}"));
                    }
                    if let Some(m) = bound("exclusiveMaximum")
                        && x >= m
                    {
                        self.fail(path, format!("must be < {m} but found {x}"));
                    }
                    if let Some(m) = bound("multipleOf")
                        && m > 0.0
                        && (x / m).fract().abs() > 1e-9
                    {
                        self.fail(path, format!("{x} not multipleOf {m}"));
                    }
                }
                if let J::String(st) = v {
                    let len = st.chars().count();
                    if let Some(m) = s.get("minLength").and_then(J::as_u64)
                        && (len as u64) < m
                    {
                        self.fail(path, format!("minLength: got {len}, want {m}"));
                    }
                    if let Some(m) = s.get("maxLength").and_then(J::as_u64)
                        && (len as u64) > m
                    {
                        self.fail(path, format!("maxLength: got {len}, want {m}"));
                    }
                    if let Some(J::String(p)) = s.get("pattern")
                        && let Ok(re) = Regex::new(p)
                        && !re.is_match(st)
                    {
                        self.fail(
                            path,
                            format!(
                                "{} does not match pattern {}",
                                show(v),
                                show(&J::String(p.clone()))
                            ),
                        );
                    }
                }
                if let J::Array(items) = v {
                    if let Some(m) = s.get("minItems").and_then(J::as_u64)
                        && (items.len() as u64) < m
                    {
                        self.fail(path, format!("minItems: got {}, want {m}", items.len()));
                    }
                    if let Some(m) = s.get("maxItems").and_then(J::as_u64)
                        && (items.len() as u64) > m
                    {
                        self.fail(path, format!("maxItems: got {}, want {m}", items.len()));
                    }
                    if s.get("uniqueItems").and_then(J::as_bool) == Some(true) {
                        for i in 0..items.len() {
                            for j in i + 1..items.len() {
                                if json_eq(&items[i], &items[j]) {
                                    self.fail(path, format!("items at {i} and {j} are equal"));
                                }
                            }
                        }
                    }
                    let prefix = s.get("prefixItems").and_then(J::as_array);
                    let tuple = match s.get("items") {
                        Some(J::Array(t)) => Some(t),
                        _ => prefix,
                    };
                    let n_tuple = tuple.map_or(0, Vec::len);
                    if let Some(t) = tuple {
                        for (i, (sch, it)) in t.iter().zip(items).enumerate() {
                            self.validate(sch, it, &format!("{path}/{i}"));
                        }
                    }
                    let rest = match (s.get("items"), prefix) {
                        (Some(J::Array(_)), _) => s.get("additionalItems"),
                        (Some(it), _) => Some(it),
                        (None, _) => None,
                    };
                    if let Some(sch) = rest {
                        for (i, it) in items.iter().enumerate().skip(n_tuple) {
                            self.validate(sch, it, &format!("{path}/{i}"));
                        }
                    }
                    if let Some(c) = s.get("contains")
                        && !items.iter().any(|it| self.is_valid(c, it, path))
                    {
                        self.fail(path, "no items match contains schema".into());
                    }
                }
                if let J::Object(obj) = v {
                    if let Some(J::Array(req)) = s.get("required") {
                        let missing: Vec<&str> = req
                            .iter()
                            .filter_map(J::as_str)
                            .filter(|k| !obj.contains_key(*k))
                            .collect();
                        match missing.len() {
                            0 => {}
                            1 => self.fail(path, format!("missing property '{}'", missing[0])),
                            _ => self.fail(
                                path,
                                format!("missing properties {}", quoted_list(missing.into_iter())),
                            ),
                        }
                    }
                    if let Some(m) = s.get("minProperties").and_then(J::as_u64)
                        && (obj.len() as u64) < m
                    {
                        self.fail(path, format!("minProperties: got {}, want {m}", obj.len()));
                    }
                    if let Some(m) = s.get("maxProperties").and_then(J::as_u64)
                        && (obj.len() as u64) > m
                    {
                        self.fail(path, format!("maxProperties: got {}, want {m}", obj.len()));
                    }
                    let props = s.get("properties").and_then(J::as_object);
                    let patterns: Vec<(Regex, &'s J)> = s
                        .get("patternProperties")
                        .and_then(J::as_object)
                        .map(|p| {
                            p.iter()
                                .filter_map(|(k, v)| Regex::new(k).ok().map(|r| (r, v)))
                                .collect()
                        })
                        .unwrap_or_default();
                    let mut extra = Vec::new();
                    for (k, val) in obj {
                        let sub = format!("{path}/{}", pointer_escape(k));
                        let mut matched = false;
                        if let Some(ps) = props.and_then(|p| p.get(k)) {
                            matched = true;
                            self.validate(ps, val, &sub);
                        }
                        for (re, ps) in &patterns {
                            if re.is_match(k) {
                                matched = true;
                                self.validate(ps, val, &sub);
                            }
                        }
                        if !matched {
                            match s.get("additionalProperties") {
                                Some(J::Bool(false)) => extra.push(k.as_str()),
                                Some(ap @ J::Object(_)) => self.validate(ap, val, &sub),
                                _ => {}
                            }
                        }
                        if let Some(pn) = s.get("propertyNames") {
                            self.validate(pn, &J::String(k.clone()), &sub);
                        }
                    }
                    if !extra.is_empty() {
                        self.fail(
                            path,
                            format!(
                                "additional properties {} not allowed",
                                quoted_list(extra.into_iter())
                            ),
                        );
                    }
                    if let Some(J::Object(deps)) =
                        s.get("dependentRequired").or_else(|| s.get("dependencies"))
                    {
                        for (k, d) in deps {
                            if !obj.contains_key(k) {
                                continue;
                            }
                            match d {
                                J::Array(req) => {
                                    for r in req.iter().filter_map(J::as_str) {
                                        if !obj.contains_key(r) {
                                            self.fail(
                                                path,
                                                format!(
                                                    "properties '{r}' required, if '{k}' exists"
                                                ),
                                            );
                                        }
                                    }
                                }
                                sch @ (J::Object(_) | J::Bool(_)) => self.validate(sch, v, path),
                                _ => {}
                            }
                        }
                    }
                }
                if let Some(J::Array(all)) = s.get("allOf") {
                    for sch in all {
                        self.validate(sch, v, path);
                    }
                }
                if let Some(J::Array(any)) = s.get("anyOf")
                    && !any.iter().any(|sch| self.is_valid(sch, v, path))
                {
                    self.fail(path, "anyOf failed".into());
                }
                if let Some(J::Array(one)) = s.get("oneOf") {
                    let n = one.iter().filter(|sch| self.is_valid(sch, v, path)).count();
                    if n != 1 {
                        self.fail(path, format!("oneOf failed, {n} subschemas matched"));
                    }
                }
                if let Some(not) = s.get("not")
                    && self.is_valid(not, v, path)
                {
                    self.fail(path, "not failed".into());
                }
                if let Some(cond) = s.get("if") {
                    let branch = if self.is_valid(cond, v, path) {
                        "then"
                    } else {
                        "else"
                    };
                    if let Some(b) = s.get(branch) {
                        self.validate(b, v, path);
                    }
                }
            }
            _ => {}
        }
        self.depth -= 1;
    }
}

/// Validate `values` against a chart's schema document.
pub(crate) fn validate(schema: &[u8], values: &J) -> Result<Vec<Violation>, String> {
    let root: J =
        serde_json::from_slice(schema).map_err(|e| format!("invalid values.schema.json: {e}"))?;
    let mut v = Validator {
        root: &root,
        out: Vec::new(),
        depth: 0,
    };
    v.validate(&root, values, "");
    let mut seen = HashSet::new();
    v.out
        .retain(|x| seen.insert((x.path.clone(), x.message.clone())));
    Ok(v.out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn check(schema: &J, v: &J) -> Vec<String> {
        validate(schema.to_string().as_bytes(), v)
            .unwrap()
            .into_iter()
            .map(|x| format!("{}: {}", x.path, x.message))
            .collect()
    }

    #[test]
    fn keywords() {
        let s = json!({
            "type": "object",
            "required": ["name"],
            "additionalProperties": false,
            "properties": {
                "name": {"type": "string", "minLength": 2},
                "replicas": {"type": "integer", "minimum": 1},
                "mode": {"enum": ["a", "b"]},
                "ports": {"type": "array", "items": {"$ref": "#/definitions/port"}}
            },
            "definitions": {"port": {"type": "integer", "maximum": 65535}}
        });
        assert!(check(&s, &json!({"name": "ok", "replicas": 2.0, "ports": [80.0]})).is_empty());
        assert_eq!(
            check(
                &s,
                &json!({"replicas": 1.5, "mode": "c", "ports": [70000.0], "x": 1})
            ),
            vec![
                ": missing property 'name'",
                "/mode: value must be one of 'a', 'b'",
                "/ports/0: must be <= 65535 but found 70000",
                "/replicas: got number, want integer",
                ": additional properties 'x' not allowed",
            ]
        );
    }
}

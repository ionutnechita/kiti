// SPDX-License-Identifier: Apache-2.0
//! Semantic versions and constraints with the semantics of the Go
//! `Masterminds/semver/v3` library (used by sprig and Helm): lenient
//! parsing (`v1.2` is `1.2.0`), `x`/`*` wildcards, `~`, `^`, hyphen ranges,
//! `||` and `,` combinations, and prerelease exclusion unless the
//! constraint itself names a prerelease.

use std::cmp::Ordering;
use std::sync::LazyLock;

use regex::Regex;

use crate::value::{Object, Value};

/// A parsed version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: String,
    pub metadata: String,
    pub original: String,
}

const CV: &str = r"v?([0-9|x|X|\*]+)(\.[0-9|x|X|\*]+)?(\.[0-9|x|X|\*]+)?(-([0-9A-Za-z\-]+(\.[0-9A-Za-z\-]+)*))?(\+([0-9A-Za-z\-]+(\.[0-9A-Za-z\-]+)*))?";
const OPS: &str = r"=||!=|>|<|>=|=>|<=|=<|~|~>|\^";

static LOOSE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^v?([0-9]+)(\.[0-9]+)?(\.[0-9]+)?(-([0-9A-Za-z\-]+(\.[0-9A-Za-z\-]+)*))?(\+([0-9A-Za-z\-]+(\.[0-9A-Za-z\-]+)*))?$")
        .expect("valid regex")
});
static CONSTRAINT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^\s*({OPS})\s*({CV})\s*$")).expect("valid regex"));
static RANGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"\s*({CV})\s+-\s+({CV})\s*")).expect("valid regex"));
static FIND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"({OPS})\s*({CV})")).expect("valid regex"));
static VALID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^(\s*({OPS})\s*({CV})\s*)((?:\s+|,\s*)({OPS})\s*({CV})\s*)*$"
    ))
    .expect("valid regex")
});

fn contains_only(s: &str, allowed: impl Fn(char) -> bool) -> bool {
    s.chars().all(allowed)
}

impl Version {
    /// Parse leniently (`NewVersion` with coercion).
    pub fn parse(v: &str) -> Result<Version, String> {
        let Some(m) = LOOSE.captures(v) else {
            return Err("invalid semantic version".into());
        };
        let g = |i: usize| m.get(i).map_or("", |x| x.as_str());
        let num = |s: &str| -> Result<u64, String> {
            s.trim_start_matches('.')
                .parse::<u64>()
                .map_err(|e| format!("error parsing version segment: {e}"))
        };
        let major = num(g(1))?;
        let minor = if g(2).is_empty() { 0 } else { num(g(2))? };
        let patch = if g(3).is_empty() { 0 } else { num(g(3))? };
        let pre = g(5).to_string();
        let metadata = g(8).to_string();
        for p in pre.split('.').filter(|_| !pre.is_empty()) {
            if p.is_empty() {
                return Err("invalid prerelease string".into());
            }
            if contains_only(p, |c| c.is_ascii_digit()) {
                if p.len() > 1 && p.starts_with('0') {
                    return Err("version segment starts with 0".into());
                }
            } else if !contains_only(p, |c| c.is_ascii_alphanumeric() || c == '-') {
                return Err("invalid prerelease string".into());
            }
        }
        for p in metadata.split('.').filter(|_| !metadata.is_empty()) {
            if p.is_empty() || !contains_only(p, |c| c.is_ascii_alphanumeric() || c == '-') {
                return Err("invalid metadata string".into());
            }
        }
        Ok(Version {
            major,
            minor,
            patch,
            pre,
            metadata,
            original: v.to_string(),
        })
    }

    /// Precedence comparison (metadata ignored).
    pub fn compare(&self, o: &Version) -> Ordering {
        self.major
            .cmp(&o.major)
            .then(self.minor.cmp(&o.minor))
            .then(self.patch.cmp(&o.patch))
            .then_with(|| match (self.pre.is_empty(), o.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => compare_prerelease(&self.pre, &o.pre),
            })
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.pre.is_empty() {
            write!(f, "-{}", self.pre)?;
        }
        if !self.metadata.is_empty() {
            write!(f, "+{}", self.metadata)?;
        }
        Ok(())
    }
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let sa: Vec<&str> = a.split('.').collect();
    let sb: Vec<&str> = b.split('.').collect();
    for i in 0..sa.len().max(sb.len()) {
        let x = sa.get(i).copied().unwrap_or("");
        let y = sb.get(i).copied().unwrap_or("");
        let d = compare_pre_part(x, y);
        if d != Ordering::Equal {
            return d;
        }
    }
    Ordering::Equal
}

fn compare_pre_part(s: &str, o: &str) -> Ordering {
    if s == o {
        return Ordering::Equal;
    }
    if s.is_empty() {
        return Ordering::Less;
    }
    if o.is_empty() {
        return Ordering::Greater;
    }
    match (s.parse::<u64>(), o.parse::<u64>()) {
        (Err(_), Err(_)) => {
            if s > o {
                Ordering::Greater
            } else {
                Ordering::Less
            }
        }
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Ok(a), Ok(b)) => {
            if a > b {
                Ordering::Greater
            } else {
                Ordering::Less
            }
        }
    }
}

#[derive(Debug, Clone)]
struct Constraint {
    con: Version,
    op: String,
    minor_dirty: bool,
    patch_dirty: bool,
    dirty: bool,
}

/// A parsed constraint expression.
#[derive(Debug, Clone)]
pub struct Constraints {
    ors: Vec<Vec<Constraint>>,
    has_pre: Vec<bool>,
}

fn is_x(s: &str) -> bool {
    matches!(s, "x" | "X" | "*")
}

fn rewrite_range(i: &str) -> String {
    let mut o = i.to_string();
    for m in RANGE.captures_iter(i) {
        let whole = m.get(0).map_or("", |x| x.as_str());
        let a = m.get(1).map_or("", |x| x.as_str());
        let b = m.get(11).map_or("", |x| x.as_str());
        o = o.replacen(whole, &format!(">= {a}, <= {b} "), 1);
    }
    o
}

fn parse_constraint(c: &str) -> Result<Constraint, String> {
    if c.is_empty() {
        return Ok(Constraint {
            con: Version::parse("0.0.0")?,
            op: String::new(),
            minor_dirty: false,
            patch_dirty: false,
            dirty: true,
        });
    }
    let Some(m) = CONSTRAINT.captures(c) else {
        return Err(format!("improper constraint: {c}"));
    };
    let g = |i: usize| m.get(i).map_or("", |x| x.as_str());
    let (m3, m4, m5, m6) = (g(3), g(4), g(5), g(6));
    let mut ver = g(2).to_string();
    let (mut minor_dirty, mut patch_dirty, mut dirty) = (false, false, false);
    if is_x(m3) || m3.is_empty() {
        ver = format!("0.0.0{m6}");
        dirty = true;
    } else if is_x(m4.trim_start_matches('.')) || m4.is_empty() {
        minor_dirty = true;
        dirty = true;
        ver = format!("{m3}.0.0{m6}");
    } else if is_x(m5.trim_start_matches('.')) || m5.is_empty() {
        dirty = true;
        patch_dirty = true;
        ver = format!("{m3}{m4}.0{m6}");
    }
    let con = Version::parse(&ver).map_err(|_| "constraint parser error".to_string())?;
    Ok(Constraint {
        con,
        op: g(1).to_string(),
        minor_dirty,
        patch_dirty,
        dirty,
    })
}

impl Constraints {
    pub fn parse(c: &str) -> Result<Constraints, String> {
        let c = rewrite_range(c);
        let mut ors = Vec::new();
        let mut has_pre = Vec::new();
        for v in c.split("||") {
            if !VALID.is_match(v) {
                return Err(format!("improper constraint: {v}"));
            }
            let mut cs: Vec<&str> = FIND.find_iter(v).map(|m| m.as_str()).collect();
            if cs.is_empty() {
                cs.push(v);
            }
            let mut res = Vec::new();
            let mut pre = false;
            for s in cs {
                let pc = parse_constraint(s)?;
                if !pc.con.pre.is_empty() {
                    pre = true;
                }
                res.push(pc);
            }
            ors.push(res);
            has_pre.push(pre);
        }
        Ok(Constraints { ors, has_pre })
    }

    pub fn check(&self, v: &Version) -> bool {
        self.ors
            .iter()
            .zip(&self.has_pre)
            .any(|(and, pre)| and.iter().all(|c| check(c, v, *pre)))
    }
}

fn check(c: &Constraint, v: &Version, include_pre: bool) -> bool {
    if !v.pre.is_empty() && !include_pre {
        return false;
    }
    let cmp = v.compare(&c.con);
    match c.op.as_str() {
        "" | "=" => {
            if c.dirty {
                tilde(c, v)
            } else {
                cmp == Ordering::Equal
            }
        }
        "!=" => not_equal(c, v),
        ">" => {
            if !c.dirty {
                return cmp == Ordering::Greater;
            }
            if v.major != c.con.major {
                return v.major > c.con.major;
            }
            if c.minor_dirty {
                return false;
            }
            if c.patch_dirty {
                return v.minor > c.con.minor;
            }
            cmp == Ordering::Greater
        }
        "<" => cmp == Ordering::Less,
        ">=" | "=>" => cmp != Ordering::Less,
        "<=" | "=<" => {
            if !c.dirty {
                return cmp != Ordering::Greater;
            }
            if v.major > c.con.major {
                return false;
            }
            !(v.major == c.con.major && v.minor > c.con.minor && !c.minor_dirty)
        }
        "~" | "~>" => tilde(c, v),
        "^" => caret(c, v),
        _ => false,
    }
}

fn not_equal(c: &Constraint, v: &Version) -> bool {
    if c.dirty {
        if c.con.major != v.major {
            return true;
        }
        if c.con.minor != v.minor && !c.minor_dirty {
            return true;
        } else if c.minor_dirty {
            return false;
        } else if c.con.patch != v.patch && !c.patch_dirty {
            return true;
        } else if c.patch_dirty {
            if !v.pre.is_empty() || !c.con.pre.is_empty() {
                return compare_prerelease(&v.pre, &c.con.pre) != Ordering::Equal;
            }
            return false;
        }
    }
    v.compare(&c.con) != Ordering::Equal
}

fn tilde(c: &Constraint, v: &Version) -> bool {
    if v.compare(&c.con) == Ordering::Less {
        return false;
    }
    if c.con.major == 0 && c.con.minor == 0 && c.con.patch == 0 && !c.minor_dirty && !c.patch_dirty
    {
        return true;
    }
    if v.major != c.con.major {
        return false;
    }
    v.minor == c.con.minor || c.minor_dirty
}

fn caret(c: &Constraint, v: &Version) -> bool {
    if v.compare(&c.con) == Ordering::Less {
        return false;
    }
    if c.con.major > 0 || c.minor_dirty {
        return v.major == c.con.major;
    }
    if c.con.major == 0 && v.major > 0 {
        return false;
    }
    if c.con.minor > 0 || c.patch_dirty {
        return v.minor == c.con.minor;
    }
    if c.con.minor == 0 && v.minor > 0 {
        return false;
    }
    c.con.patch == v.patch
}

/// Whether `version` satisfies `constraint` (Helm's `IsCompatibleRange`
/// and sprig's `semverCompare`).
pub fn matches(constraint: &str, version: &str) -> Result<bool, String> {
    let c = Constraints::parse(constraint)?;
    let v = Version::parse(version)?;
    Ok(c.check(&v))
}

/// A version exposed to templates (sprig `semver`).
#[derive(Debug, Clone)]
pub(crate) struct VersionObject(pub Version);

fn uint(n: u64) -> Value {
    Value::Int(i64::try_from(n).unwrap_or(i64::MAX))
}

impl Object for VersionObject {
    fn type_name(&self) -> String {
        "*semver.Version".into()
    }

    fn has_method(&self, name: &str) -> bool {
        matches!(
            name,
            "Major"
                | "Minor"
                | "Patch"
                | "Prerelease"
                | "Metadata"
                | "Original"
                | "String"
                | "Compare"
                | "LessThan"
                | "GreaterThan"
                | "Equal"
                | "LessThanEqual"
                | "GreaterThanEqual"
        )
    }

    fn call_method(&self, name: &str, args: &[Value]) -> Result<Value, String> {
        let v = &self.0;
        let other = || -> Result<Version, String> {
            match args.first() {
                Some(Value::Object(o)) => o
                    .as_any()
                    .and_then(|a| a.downcast_ref::<VersionObject>())
                    .map(|x| x.0.clone())
                    .ok_or_else(|| "expected *semver.Version".to_string()),
                Some(Value::String(s)) => Version::parse(s),
                _ => Err("expected *semver.Version".into()),
            }
        };
        Ok(match name {
            "Major" => uint(v.major),
            "Minor" => uint(v.minor),
            "Patch" => uint(v.patch),
            "Prerelease" => Value::from(v.pre.as_str()),
            "Metadata" => Value::from(v.metadata.as_str()),
            "Original" => Value::from(v.original.as_str()),
            "String" => Value::from(v.to_string()),
            "Compare" => Value::Int(match v.compare(&other()?) {
                Ordering::Less => -1,
                Ordering::Equal => 0,
                Ordering::Greater => 1,
            }),
            "LessThan" => Value::Bool(v.compare(&other()?) == Ordering::Less),
            "GreaterThan" => Value::Bool(v.compare(&other()?) == Ordering::Greater),
            "Equal" => Value::Bool(v.compare(&other()?) == Ordering::Equal),
            "LessThanEqual" => Value::Bool(v.compare(&other()?) != Ordering::Greater),
            "GreaterThanEqual" => Value::Bool(v.compare(&other()?) != Ordering::Less),
            _ => return Err(format!("can't call method {name} on type *semver.Version")),
        })
    }

    fn format(&self) -> String {
        self.0.to_string()
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn masterminds_semantics() {
        assert!(matches(">=1.19-0", "v1.34.0").unwrap());
        assert!(matches(">=1.19-0", "v1.19.0-gke.1").unwrap());
        assert!(!matches(">=1.19", "v1.20.0-rc.1").unwrap());
        assert!(matches("^1.2", "1.9.0").unwrap());
        assert!(!matches("^1.2", "2.0.0").unwrap());
        assert!(matches("~1.2.3", "1.2.9").unwrap());
        assert!(!matches("~1.2.3", "1.3.0").unwrap());
        assert!(matches("1.2.x", "1.2.7").unwrap());
        assert!(matches(">1.0, <2.0 || >=3", "3.1.0").unwrap());
        assert!(matches("1.1 - 1.5", "1.4.0").unwrap());
        assert!(matches("*", "0.0.1").unwrap());
        assert!(matches(">= 1.2.3", "1.2.3").unwrap());
        assert!(matches("<1.25.0-0", "v1.24.3").unwrap());
        assert!(matches("^0.2.3", "0.2.9").unwrap());
        assert!(!matches("^0.2.3", "0.3.0").unwrap());
    }
}

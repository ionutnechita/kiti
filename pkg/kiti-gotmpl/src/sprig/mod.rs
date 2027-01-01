// SPDX-License-Identifier: Apache-2.0
//! The sprig v3 function library (`sprig.TxtFuncMap()`).
//!
//! Functions follow sprig's Go implementation, including its quirks
//! (`default` treats Go zero values as empty, `merge` follows `mergo`,
//! math functions convert with `spf13/cast` rules). Functions that read the
//! process environment (`env`, `expandenv`) or the network
//! (`getHostByName`) are not provided.

mod crypto;
mod date;
mod decimal;
mod extra;

use std::fmt::Write as _;
use std::rc::Rc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use regex::Regex;
use sha2::Digest as _;

use crate::error::FuncError;
use crate::gofmt::{quote, sprint_value};
use crate::json;
use crate::semver;
use crate::value::{Map, Value};
use crate::{Ctx, Templates};

pub(crate) type R = Result<Value, FuncError>;

/// sprig `strval`: strings as-is, everything else through `%v`.
pub(crate) fn strval(v: &Value) -> String {
    match v {
        Value::String(s) => s.to_string(),
        other => sprint_value(other),
    }
}

/// A `string` parameter. Non-strings are converted leniently.
pub(crate) fn sarg(a: &[Value], i: usize) -> String {
    match a.get(i) {
        Some(Value::String(s)) => s.to_string(),
        Some(Value::Nil) | None => String::new(),
        Some(v) => strval(v),
    }
}

/// An `int` parameter.
pub(crate) fn iarg(a: &[Value], i: usize) -> Result<i64, FuncError> {
    match a.get(i) {
        Some(Value::Int(n)) => Ok(*n),
        #[allow(clippy::cast_possible_truncation)]
        Some(Value::Float(f)) => Ok(*f as i64),
        Some(Value::Bool(b)) => Ok(i64::from(*b)),
        Some(Value::String(s)) => s.parse::<i64>().map_err(|_| {
            FuncError::msg("wrong type for value; expected int; got string".to_string())
        }),
        Some(v) => Err(FuncError::msg(format!(
            "wrong type for value; expected int; got {}",
            v.type_name()
        ))),
        None => Err(FuncError::msg("missing argument")),
    }
}

pub(crate) fn nargs(a: &[Value], n: usize, name: &str) -> Result<(), FuncError> {
    if a.len() == n {
        Ok(())
    } else {
        Err(FuncError::args(format!(
            "wrong number of args for {name}: want {n} got {}",
            a.len()
        )))
    }
}

fn min_args(a: &[Value], n: usize, name: &str) -> Result<(), FuncError> {
    if a.len() >= n {
        Ok(())
    } else {
        Err(FuncError::msg(format!(
            "wrong number of args for {name}: want at least {n} got {}",
            a.len()
        )))
    }
}

fn trim_zero_decimal(s: &str) -> &str {
    let b = s.as_bytes();
    let mut found_zero = false;
    for i in (1..=b.len()).rev() {
        match b[i - 1] {
            b'.' => {
                if found_zero {
                    return &s[..i - 1];
                }
            }
            b'0' => found_zero = true,
            _ => return s,
        }
    }
    s
}

/// `cast.ToInt64`.
pub(crate) fn to_int64(v: &Value) -> i64 {
    match v.resolved() {
        Value::Int(i) => i,
        #[allow(clippy::cast_possible_truncation)]
        Value::Float(f) => f as i64,
        Value::Bool(b) => i64::from(b),
        Value::String(ref s) => crate::parse::parse_go_int(trim_zero_decimal(s)).unwrap_or(0),
        _ => 0,
    }
}

/// `cast.ToFloat64`.
pub(crate) fn to_float64(v: &Value) -> f64 {
    match v.resolved() {
        #[allow(clippy::cast_precision_loss)]
        Value::Int(i) => i as f64,
        Value::Float(f) => f,
        Value::Bool(b) => f64::from(u8::from(b)),
        Value::String(ref s) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn str_list(items: Vec<String>) -> Value {
    Value::from(items.into_iter().map(Value::from).collect::<Vec<_>>())
}

/// sprig `strslice`.
fn strslice(v: &Value) -> Vec<String> {
    match v.resolved() {
        Value::List(ref l) => l.iter().filter(|x| !x.is_nil()).map(strval).collect(),
        Value::Nil => Vec::new(),
        other => vec![strval(&other)],
    }
}

fn list_arg(v: &Value, what: &str) -> Result<Rc<Vec<Value>>, FuncError> {
    match v.resolved() {
        Value::List(ref l) => Ok(l.clone()),
        other => Err(FuncError::msg(format!(
            "Cannot {what} on type {}",
            other.type_name()
        ))),
    }
}

fn dict_arg(a: &[Value], i: usize) -> Result<Rc<std::cell::RefCell<Map>>, FuncError> {
    match a.get(i).map(Value::resolved) {
        Some(Value::Map(ref m)) => Ok(m.clone()),
        Some(v) => Err(FuncError::msg(format!(
            "wrong type for value; expected map[string]interface {{}}; got {}",
            v.type_name()
        ))),
        None => Err(FuncError::msg("missing argument")),
    }
}

/// Simple (one-to-one) case mapping, like Go's `unicode.ToUpper`.
fn simple_upper(c: char) -> char {
    let mut it = c.to_uppercase();
    match (it.next(), it.next()) {
        (Some(u), None) => u,
        _ => c,
    }
}

fn simple_lower(c: char) -> char {
    let mut it = c.to_lowercase();
    match (it.next(), it.next()) {
        (Some(u), None) => u,
        _ => c,
    }
}

/// Go `strings.Title`.
fn title(s: &str) -> String {
    let is_sep = |c: char| -> bool {
        if c.is_ascii() {
            return !(c.is_ascii_alphanumeric() || c == '_');
        }
        if c.is_alphabetic() || c.is_numeric() {
            return false;
        }
        c.is_whitespace()
    };
    let mut prev = ' ';
    s.chars()
        .map(|c| {
            let out = if is_sep(prev) { simple_upper(c) } else { c };
            prev = c;
            out
        })
        .collect()
}

fn split_go(s: &str, sep: &str, n: i64) -> Vec<String> {
    if n == 0 {
        return Vec::new();
    }
    if sep.is_empty() {
        let chars: Vec<String> = s.chars().map(String::from).collect();
        if n > 0 && chars.len() > usize::try_from(n).unwrap_or(usize::MAX) {
            let k = usize::try_from(n).unwrap_or(0) - 1;
            let mut out: Vec<String> = chars[..k].to_vec();
            out.push(chars[k..].concat());
            return out;
        }
        return chars;
    }
    if n < 0 {
        s.split(sep).map(str::to_string).collect()
    } else {
        s.splitn(usize::try_from(n).unwrap_or(usize::MAX), sep)
            .map(str::to_string)
            .collect()
    }
}

fn index_dict(parts: Vec<String>) -> Value {
    Value::from(
        parts
            .into_iter()
            .enumerate()
            .map(|(i, p)| (format!("_{i}"), Value::from(p)))
            .collect::<Map>(),
    )
}

fn until_step(start: i64, stop: i64, step: i64) -> Vec<i64> {
    let mut v = Vec::new();
    if stop < start {
        if step >= 0 {
            return v;
        }
        let mut i = start;
        while i > stop {
            v.push(i);
            i += step;
        }
        return v;
    }
    if step <= 0 {
        return v;
    }
    let mut i = start;
    while i < stop {
        v.push(i);
        i += step;
    }
    v
}

fn int_list(v: Vec<i64>) -> Value {
    Value::from(v.into_iter().map(Value::Int).collect::<Vec<_>>())
}

/// goutils `WrapCustom`.
fn wrap_custom(s: &str, width: i64, nl: &str, long_words: bool) -> String {
    if s.is_empty() {
        return String::new();
    }
    let nl = if nl.is_empty() { "\n" } else { nl };
    let w = usize::try_from(width.max(1)).unwrap_or(1);
    let b = s.as_bytes();
    let len = b.len();
    let mut off = 0usize;
    let mut out = String::new();
    let sub = |a: usize, z: usize| String::from_utf8_lossy(&b[a..z]).into_owned();
    while len - off > w {
        if b[off] == b' ' {
            off += 1;
            continue;
        }
        let end = (w + off + 1).min(len);
        let at = b[off..end].iter().rposition(|&c| c == b' ');
        if let Some(rel) = at {
            out.push_str(&sub(off, off + rel));
            out.push_str(nl);
            off = off + rel + 1;
        } else if long_words {
            out.push_str(&sub(off, off + w));
            out.push_str(nl);
            off += w;
        } else {
            let end = w + off;
            match b[end..].iter().position(|&c| c == b' ') {
                None => {
                    out.push_str(&sub(off, len));
                    off = len;
                }
                Some(i) => {
                    out.push_str(&sub(off, end + i));
                    out.push_str(nl);
                    off = end + i + 1;
                }
            }
        }
    }
    out.push_str(&sub(off, len));
    out
}

fn words(s: &str) -> Vec<String> {
    // Split into words on connectors and lower→upper boundaries.
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c == '-' || c == '_' || c.is_whitespace() || (c.is_ascii_punctuation()) {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if c.is_uppercase() && !cur.is_empty() {
            let prev = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if prev.is_lowercase() || prev.is_numeric() || (prev.is_uppercase() && next_lower) {
                out.push(std::mem::take(&mut cur));
            }
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn regex(pat: &str) -> Result<Regex, FuncError> {
    Regex::new(pat).map_err(|e| FuncError::msg(format!("error parsing regexp: {e}")))
}

fn regex_find_all(re: &Regex, s: &str, n: i64) -> Vec<String> {
    let it = re.find_iter(s).map(|m| m.as_str().to_string());
    if n < 0 {
        it.collect()
    } else {
        it.take(usize::try_from(n).unwrap_or(0)).collect()
    }
}

fn regex_split(re: &Regex, s: &str, n: i64) -> Vec<String> {
    if n == 0 {
        return Vec::new();
    }
    if re.as_str().is_empty() && s.is_empty() {
        return vec![String::new()];
    }
    if n < 0 {
        re.split(s).map(str::to_string).collect()
    } else {
        re.splitn(s, usize::try_from(n).unwrap_or(usize::MAX))
            .map(str::to_string)
            .collect()
    }
}

/// Go `path.Clean`.
pub(crate) fn path_clean(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let rooted = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    let joined = parts.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".into(),
        (false, false) => joined,
    }
}

fn path_base(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let t = p.trim_end_matches('/');
    if t.is_empty() {
        return "/".into();
    }
    t.rsplit('/').next().unwrap_or(t).to_string()
}

fn path_dir(p: &str) -> String {
    let i = p.rfind('/').map_or(0, |i| i + 1);
    path_clean(&p[..i])
}

fn path_ext(p: &str) -> String {
    for (i, c) in p.char_indices().rev() {
        if c == '/' {
            break;
        }
        if c == '.' {
            return p[i..].to_string();
        }
    }
    String::new()
}

/// mergo `Merge`/`MergeWithOverwrite` on `map[string]interface{}`.
pub(crate) fn mergo(dst: &Rc<std::cell::RefCell<Map>>, src: &Map, overwrite: bool) {
    let Some(_level) = crate::nesting::enter() else {
        return;
    };
    for (k, sv) in src {
        let dv = dst.borrow().get(k).cloned();
        match sv {
            Value::Nil => {
                if overwrite {
                    dst.borrow_mut().insert(k.clone(), Value::Nil);
                }
                continue;
            }
            Value::Map(sm) => {
                if let Some(Value::Map(dm)) = &dv
                    && !Rc::ptr_eq(dm, sm)
                {
                    let s = sm.borrow().clone();
                    mergo(dm, &s, overwrite);
                }
                if let Some(d @ Value::Map(_)) = &dv
                    && !d.is_empty()
                {
                    continue;
                }
            }
            Value::List(_) => {
                let dst_empty = dst.borrow().is_empty();
                let slice = if overwrite || dst_empty {
                    sv.clone()
                } else {
                    match &dv {
                        None | Some(Value::Nil) => Value::from(Vec::new()),
                        Some(d) => d.clone(),
                    }
                };
                dst.borrow_mut().insert(k.clone(), slice);
                if let Some(d) = &dv
                    && !d.is_empty()
                {
                    continue;
                }
            }
            _ => {}
        }
        let set = overwrite || dv.as_ref().is_none_or(Value::is_empty);
        if set {
            dst.borrow_mut().insert(k.clone(), sv.clone());
        }
    }
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + u32::from(x)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn b32_encode(data: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::new();
    for chunk in data.chunks(5) {
        let mut buf = [0u8; 5];
        buf[..chunk.len()].copy_from_slice(chunk);
        let n = u64::from_be_bytes([0, 0, 0, buf[0], buf[1], buf[2], buf[3], buf[4]]);
        let chars = match chunk.len() {
            1 => 2,
            2 => 4,
            3 => 5,
            4 => 7,
            _ => 8,
        };
        for i in 0..8 {
            if i < chars {
                let idx = usize::try_from((n >> (35 - i * 5)) & 31).unwrap_or(0);
                out.push(char::from(A[idx]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn b32_decode(s: &str) -> Result<Vec<u8>, String> {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let s = s.trim_end_matches('=');
    let mut bits: u64 = 0;
    let mut nbits = 0;
    let mut out = Vec::new();
    for (i, c) in s.bytes().enumerate() {
        let Some(v) = A.iter().position(|&x| x == c) else {
            return Err(format!("illegal base32 data at input byte {i}"));
        };
        bits = (bits << 5) | v as u64;
        nbits += 5;
        if nbits >= 8 {
            nbits -= 8;
            out.push(u8::try_from((bits >> nbits) & 0xff).unwrap_or(0));
        }
    }
    Ok(out)
}

fn rand_string(n: i64, alphabet: &[u8]) -> Result<String, FuncError> {
    use rand::RngExt as _;
    if n < 0 {
        return Err(FuncError::msg(format!(
            "randomstringutils illegal argument: Requested random string length {n} is less than 0."
        )));
    }
    let mut rng = rand::rng();
    Ok((0..n)
        .map(|_| char::from(alphabet[rng.random_range(0..alphabet.len())]))
        .collect())
}

fn values_eq_list(l: &[Value], v: &Value) -> bool {
    l.iter().any(|x| x.deep_equal(v))
}

#[allow(clippy::too_many_lines)]
pub(crate) fn register(t: &mut Templates) {
    let reg =
        |t: &mut Templates, name: &str, f: fn(&mut Ctx<'_>, &[Value]) -> R| t.add_func(name, f);

    // --- strings
    reg(t, "hello", |_, _| Ok(Value::from("Hello!")));
    reg(t, "trim", |_, a| Ok(Value::from(sarg(a, 0).trim())));
    let trim_all: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        let cut = sarg(a, 0);
        Ok(Value::from(sarg(a, 1).trim_matches(|c| cut.contains(c))))
    };
    reg(t, "trimAll", trim_all);
    reg(t, "trimall", trim_all);
    reg(t, "trimPrefix", |_, a| {
        let p = sarg(a, 0);
        let s = sarg(a, 1);
        Ok(Value::from(s.strip_prefix(p.as_str()).unwrap_or(&s)))
    });
    reg(t, "trimSuffix", |_, a| {
        let p = sarg(a, 0);
        let s = sarg(a, 1);
        Ok(Value::from(s.strip_suffix(p.as_str()).unwrap_or(&s)))
    });
    reg(t, "upper", |_, a| {
        Ok(Value::from(
            sarg(a, 0).chars().map(simple_upper).collect::<String>(),
        ))
    });
    reg(t, "lower", |_, a| {
        Ok(Value::from(
            sarg(a, 0).chars().map(simple_lower).collect::<String>(),
        ))
    });
    reg(t, "title", |_, a| Ok(Value::from(title(&sarg(a, 0)))));
    reg(t, "untitle", |_, a| {
        let s = sarg(a, 0);
        let mut c = s.chars();
        Ok(Value::from(match c.next() {
            Some(f) => f.to_lowercase().collect::<String>() + c.as_str(),
            None => String::new(),
        }))
    });
    reg(t, "repeat", |_, a| {
        let n = iarg(a, 0)?;
        let n = usize::try_from(n).map_err(|_| FuncError::msg("strings: negative Repeat count"))?;
        Ok(Value::from(sarg(a, 1).repeat(n)))
    });
    reg(t, "substr", |_, a| {
        let (start, end, s) = (iarg(a, 0)?, iarg(a, 1)?, sarg(a, 2));
        let b = s.as_bytes();
        let len = i64::try_from(b.len()).unwrap_or(i64::MAX);
        let (x, y) = if start < 0 {
            (0, end)
        } else if end < 0 || end > len {
            (start, len)
        } else {
            (start, end)
        };
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return Err(FuncError::msg("runtime error: slice bounds out of range"));
        };
        if x > y || y > b.len() {
            return Err(FuncError::msg(format!(
                "runtime error: slice bounds out of range [{x}:{y}]"
            )));
        }
        Ok(Value::from(String::from_utf8_lossy(&b[x..y]).into_owned()))
    });
    reg(t, "nospace", |_, a| {
        Ok(Value::from(
            sarg(a, 0)
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>(),
        ))
    });
    reg(t, "trunc", |_, a| {
        let (c, s) = (iarg(a, 0)?, sarg(a, 1));
        let len = i64::try_from(s.len()).unwrap_or(i64::MAX);
        let b = s.as_bytes();
        let out = if c < 0 && len + c > 0 {
            &b[usize::try_from(len + c).unwrap_or(0)..]
        } else if c >= 0 && len > c {
            &b[..usize::try_from(c).unwrap_or(0)]
        } else {
            b
        };
        Ok(Value::from(String::from_utf8_lossy(out).into_owned()))
    });
    reg(t, "abbrev", |_, a| {
        let (w, s) = (iarg(a, 0)?, sarg(a, 1));
        let w = usize::try_from(w).unwrap_or(0);
        if w < 4 || s.len() <= w {
            return Ok(Value::from(s));
        }
        Ok(Value::from(format!(
            "{}...",
            String::from_utf8_lossy(&s.as_bytes()[..w - 3])
        )))
    });
    reg(t, "abbrevboth", |_, a| {
        let (l, r, s) = (iarg(a, 0)?, iarg(a, 1)?, sarg(a, 2));
        if r < 4 || (l > 0 && r < 7) {
            return Ok(Value::from(s));
        }
        let (l, r) = (
            usize::try_from(l.max(0)).unwrap_or(0),
            usize::try_from(r).unwrap_or(0),
        );
        let b = s.as_bytes();
        if b.len() <= r {
            return Ok(Value::from(s));
        }
        let mut off = l.min(b.len());
        if b.len() - off < r - 3 {
            off = b.len() - (r - 3);
        }
        if off <= 4 {
            return Ok(Value::from(format!(
                "{}...",
                String::from_utf8_lossy(&b[..r - 3])
            )));
        }
        if off + r - 3 < b.len() {
            let inner = String::from_utf8_lossy(&b[off..]).into_owned();
            let inner_b = inner.as_bytes();
            let cut = (r - 3).min(inner_b.len());
            let abbr = if inner_b.len() > cut && cut >= 4 {
                format!("{}...", String::from_utf8_lossy(&inner_b[..cut - 3]))
            } else {
                inner.clone()
            };
            return Ok(Value::from(format!("...{abbr}")));
        }
        Ok(Value::from(format!(
            "...{}",
            String::from_utf8_lossy(&b[b.len() - (r - 3)..])
        )))
    });
    reg(t, "initials", |_, a| {
        Ok(Value::from(
            sarg(a, 0)
                .split_whitespace()
                .filter_map(|w| w.chars().next())
                .collect::<String>(),
        ))
    });
    reg(t, "randAlphaNum", |_, a| {
        rand_string(
            iarg(a, 0)?,
            b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz",
        )
        .map(Value::from)
    });
    reg(t, "randAlpha", |_, a| {
        rand_string(
            iarg(a, 0)?,
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz",
        )
        .map(Value::from)
    });
    reg(t, "randNumeric", |_, a| {
        rand_string(iarg(a, 0)?, b"0123456789").map(Value::from)
    });
    reg(t, "randAscii", |_, a| {
        let alphabet: Vec<u8> = (32u8..127).collect();
        rand_string(iarg(a, 0)?, &alphabet).map(Value::from)
    });
    reg(t, "swapcase", |_, a| {
        Ok(Value::from(
            sarg(a, 0)
                .chars()
                .map(|c| {
                    if c.is_uppercase() {
                        simple_lower(c)
                    } else if c.is_lowercase() {
                        simple_upper(c)
                    } else {
                        c
                    }
                })
                .collect::<String>(),
        ))
    });
    reg(t, "shuffle", |_, a| {
        use rand::seq::SliceRandom as _;
        let mut c: Vec<char> = sarg(a, 0).chars().collect();
        c.shuffle(&mut rand::rng());
        Ok(Value::from(c.into_iter().collect::<String>()))
    });
    reg(t, "snakecase", |_, a| {
        Ok(Value::from(
            words(&sarg(a, 0))
                .iter()
                .map(|w| w.to_lowercase())
                .collect::<Vec<_>>()
                .join("_"),
        ))
    });
    reg(t, "kebabcase", |_, a| {
        Ok(Value::from(
            words(&sarg(a, 0))
                .iter()
                .map(|w| w.to_lowercase())
                .collect::<Vec<_>>()
                .join("-"),
        ))
    });
    reg(t, "camelcase", |_, a| {
        let s = sarg(a, 0);
        let mut out = String::new();
        let mut up = true;
        for c in s.chars() {
            if c == '_' || c == '-' || c.is_whitespace() {
                up = true;
                continue;
            }
            if up {
                out.push(simple_upper(c));
                up = false;
            } else {
                out.push(c);
            }
        }
        Ok(Value::from(out))
    });
    reg(t, "wrap", |_, a| {
        Ok(Value::from(wrap_custom(
            &sarg(a, 1),
            iarg(a, 0)?,
            "",
            false,
        )))
    });
    reg(t, "wrapWith", |_, a| {
        Ok(Value::from(wrap_custom(
            &sarg(a, 2),
            iarg(a, 0)?,
            &sarg(a, 1),
            true,
        )))
    });
    reg(t, "contains", |_, a| {
        Ok(Value::Bool(sarg(a, 1).contains(&sarg(a, 0))))
    });
    reg(t, "hasPrefix", |_, a| {
        Ok(Value::Bool(sarg(a, 1).starts_with(&sarg(a, 0))))
    });
    reg(t, "hasSuffix", |_, a| {
        Ok(Value::Bool(sarg(a, 1).ends_with(&sarg(a, 0))))
    });
    reg(t, "quote", |_, a| {
        Ok(Value::from(
            a.iter()
                .filter(|v| !v.is_nil())
                .map(|v| quote(&strval(v)))
                .collect::<Vec<_>>()
                .join(" "),
        ))
    });
    reg(t, "squote", |_, a| {
        Ok(Value::from(
            a.iter()
                .filter(|v| !v.is_nil())
                .map(|v| format!("'{}'", sprint_value(v)))
                .collect::<Vec<_>>()
                .join(" "),
        ))
    });
    reg(t, "cat", |_, a| {
        Ok(Value::from(
            a.iter()
                .filter(|v| !v.is_nil())
                .map(sprint_value)
                .collect::<Vec<_>>()
                .join(" "),
        ))
    });
    reg(t, "indent", |_, a| {
        let pad = " ".repeat(usize::try_from(iarg(a, 0)?).unwrap_or(0));
        Ok(Value::from(format!(
            "{pad}{}",
            sarg(a, 1).replace('\n', &format!("\n{pad}"))
        )))
    });
    reg(t, "nindent", |_, a| {
        let pad = " ".repeat(usize::try_from(iarg(a, 0)?).unwrap_or(0));
        Ok(Value::from(format!(
            "\n{pad}{}",
            sarg(a, 1).replace('\n', &format!("\n{pad}"))
        )))
    });
    reg(t, "replace", |_, a| {
        Ok(Value::from(go_replace(
            &sarg(a, 2),
            &sarg(a, 0),
            &sarg(a, 1),
        )))
    });
    reg(t, "plural", |_, a| {
        Ok(if iarg(a, 2)? == 1 {
            a[0].clone()
        } else {
            a[1].clone()
        })
    });
    reg(t, "sha1sum", |_, a| {
        Ok(Value::from(hex(&<sha1::Sha1 as sha1::Digest>::digest(
            sarg(a, 0).as_bytes(),
        ))))
    });
    reg(t, "sha256sum", |_, a| {
        Ok(Value::from(hex(&sha2::Sha256::digest(
            sarg(a, 0).as_bytes(),
        ))))
    });
    reg(t, "sha512sum", |_, a| {
        Ok(Value::from(hex(&sha2::Sha512::digest(
            sarg(a, 0).as_bytes(),
        ))))
    });
    reg(t, "adler32sum", |_, a| {
        Ok(Value::from(adler32(sarg(a, 0).as_bytes()).to_string()))
    });
    reg(t, "toString", |_, a| {
        nargs(a, 1, "toString")?;
        Ok(Value::from(strval(&a[0])))
    });
    reg(t, "toStrings", |_, a| {
        Ok(str_list(strslice(a.first().unwrap_or(&Value::Nil))))
    });
    reg(t, "join", |_, a| {
        nargs(a, 2, "join")?;
        Ok(Value::from(strslice(&a[1]).join(&sarg(a, 0))))
    });
    reg(t, "split", |_, a| {
        Ok(index_dict(split_go(&sarg(a, 1), &sarg(a, 0), -1)))
    });
    reg(t, "splitList", |_, a| {
        Ok(str_list(split_go(&sarg(a, 1), &sarg(a, 0), -1)))
    });
    reg(t, "splitn", |_, a| {
        Ok(index_dict(split_go(&sarg(a, 2), &sarg(a, 0), iarg(a, 1)?)))
    });
    reg(t, "sortAlpha", |_, a| {
        let v = a.first().cloned().unwrap_or_default();
        let mut s = match v.resolved() {
            Value::List(_) => strslice(&v),
            other => vec![strval(&other)],
        };
        s.sort();
        Ok(str_list(s))
    });
    reg(t, "b64enc", |_, a| Ok(Value::from(B64.encode(sarg(a, 0)))));
    reg(t, "b64dec", |_, a| {
        Ok(Value::from(match B64.decode(sarg(a, 0)) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) => go_b64_error(&e),
        }))
    });
    reg(t, "b32enc", |_, a| {
        Ok(Value::from(b32_encode(sarg(a, 0).as_bytes())))
    });
    reg(t, "b32dec", |_, a| {
        Ok(Value::from(match b32_decode(&sarg(a, 0)) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) => e,
        }))
    });

    // --- regex
    reg(t, "regexMatch", |_, a| {
        Ok(Value::Bool(
            Regex::new(&sarg(a, 0)).is_ok_and(|r| r.is_match(&sarg(a, 1))),
        ))
    });
    reg(t, "mustRegexMatch", |_, a| {
        Ok(Value::Bool(regex(&sarg(a, 0))?.is_match(&sarg(a, 1))))
    });
    let find_all: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        Ok(str_list(regex_find_all(
            &regex(&sarg(a, 0))?,
            &sarg(a, 1),
            iarg(a, 2)?,
        )))
    };
    reg(t, "regexFindAll", find_all);
    reg(t, "mustRegexFindAll", find_all);
    let find: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        let s = sarg(a, 1);
        Ok(Value::from(
            regex(&sarg(a, 0))?.find(&s).map_or("", |m| m.as_str()),
        ))
    };
    reg(t, "regexFind", find);
    reg(t, "mustRegexFind", find);
    let repl_all: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        Ok(Value::from(
            regex(&sarg(a, 0))?
                .replace_all(&sarg(a, 1), sarg(a, 2).as_str())
                .into_owned(),
        ))
    };
    reg(t, "regexReplaceAll", repl_all);
    reg(t, "mustRegexReplaceAll", repl_all);
    let repl_lit: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        Ok(Value::from(
            regex(&sarg(a, 0))?
                .replace_all(&sarg(a, 1), regex::NoExpand(&sarg(a, 2)))
                .into_owned(),
        ))
    };
    reg(t, "regexReplaceAllLiteral", repl_lit);
    reg(t, "mustRegexReplaceAllLiteral", repl_lit);
    let split: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        Ok(str_list(regex_split(
            &regex(&sarg(a, 0))?,
            &sarg(a, 1),
            iarg(a, 2)?,
        )))
    };
    reg(t, "regexSplit", split);
    reg(t, "mustRegexSplit", split);
    reg(t, "regexQuoteMeta", |_, a| {
        Ok(Value::from(regex::escape(&sarg(a, 0))))
    });

    // --- paths
    reg(t, "base", |_, a| Ok(Value::from(path_base(&sarg(a, 0)))));
    reg(t, "dir", |_, a| Ok(Value::from(path_dir(&sarg(a, 0)))));
    reg(t, "clean", |_, a| Ok(Value::from(path_clean(&sarg(a, 0)))));
    reg(t, "ext", |_, a| Ok(Value::from(path_ext(&sarg(a, 0)))));
    reg(t, "isAbs", |_, a| {
        Ok(Value::Bool(sarg(a, 0).starts_with('/')))
    });
    reg(t, "osBase", |_, a| Ok(Value::from(path_base(&sarg(a, 0)))));
    reg(t, "osDir", |_, a| Ok(Value::from(path_dir(&sarg(a, 0)))));
    reg(t, "osClean", |_, a| {
        Ok(Value::from(path_clean(&sarg(a, 0))))
    });
    reg(t, "osExt", |_, a| Ok(Value::from(path_ext(&sarg(a, 0)))));
    reg(t, "osIsAbs", |_, a| {
        Ok(Value::Bool(sarg(a, 0).starts_with('/')))
    });

    // --- numbers
    reg(t, "atoi", |_, a| {
        let s = sarg(a, 0);
        let ok = !s.is_empty()
            && s.trim_start_matches(['+', '-'])
                .bytes()
                .all(|b| b.is_ascii_digit());
        Ok(Value::Int(if ok { s.parse().unwrap_or(0) } else { 0 }))
    });
    reg(t, "int", |_, a| {
        Ok(Value::Int(to_int64(a.first().unwrap_or(&Value::Nil))))
    });
    reg(t, "int64", |_, a| {
        Ok(Value::Int(to_int64(a.first().unwrap_or(&Value::Nil))))
    });
    reg(t, "float64", |_, a| {
        Ok(Value::Float(to_float64(a.first().unwrap_or(&Value::Nil))))
    });
    reg(t, "add1", |_, a| {
        Ok(Value::Int(
            to_int64(a.first().unwrap_or(&Value::Nil)).wrapping_add(1),
        ))
    });
    reg(t, "add", |_, a| {
        Ok(Value::Int(
            a.iter().map(to_int64).fold(0i64, i64::wrapping_add),
        ))
    });
    reg(t, "sub", |_, a| {
        nargs(a, 2, "sub")?;
        Ok(Value::Int(to_int64(&a[0]).wrapping_sub(to_int64(&a[1]))))
    });
    reg(t, "div", |_, a| {
        nargs(a, 2, "div")?;
        let d = to_int64(&a[1]);
        if d == 0 {
            return Err(FuncError::msg("runtime error: integer divide by zero"));
        }
        Ok(Value::Int(to_int64(&a[0]).wrapping_div(d)))
    });
    reg(t, "mod", |_, a| {
        nargs(a, 2, "mod")?;
        let d = to_int64(&a[1]);
        if d == 0 {
            return Err(FuncError::msg("runtime error: integer divide by zero"));
        }
        Ok(Value::Int(to_int64(&a[0]).wrapping_rem(d)))
    });
    reg(t, "mul", |_, a| {
        min_args(a, 1, "mul")?;
        Ok(Value::Int(
            a.iter().map(to_int64).fold(1i64, i64::wrapping_mul),
        ))
    });
    let max: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        min_args(a, 1, "max")?;
        Ok(Value::Int(a.iter().map(to_int64).max().unwrap_or(0)))
    };
    reg(t, "max", max);
    reg(t, "biggest", max);
    reg(t, "min", |_, a| {
        min_args(a, 1, "min")?;
        Ok(Value::Int(a.iter().map(to_int64).min().unwrap_or(0)))
    });
    reg(t, "maxf", |_, a| {
        min_args(a, 1, "maxf")?;
        Ok(Value::Float(
            a.iter().map(to_float64).fold(f64::NEG_INFINITY, f64::max),
        ))
    });
    reg(t, "minf", |_, a| {
        min_args(a, 1, "minf")?;
        Ok(Value::Float(
            a.iter().map(to_float64).fold(f64::INFINITY, f64::min),
        ))
    });
    reg(t, "add1f", |_, a| {
        Ok(Value::Float(decimal::op(
            &a[..1.min(a.len())],
            &[Value::Int(1)],
            decimal::Op::Add,
        )))
    });
    reg(t, "addf", |_, a| {
        Ok(Value::Float(decimal::op(
            &[Value::Float(0.0)],
            a,
            decimal::Op::Add,
        )))
    });
    reg(t, "subf", |_, a| {
        min_args(a, 1, "subf")?;
        Ok(Value::Float(decimal::op(
            &a[..1],
            &a[1..],
            decimal::Op::Sub,
        )))
    });
    reg(t, "mulf", |_, a| {
        min_args(a, 1, "mulf")?;
        Ok(Value::Float(decimal::op(
            &a[..1],
            &a[1..],
            decimal::Op::Mul,
        )))
    });
    reg(t, "divf", |_, a| {
        min_args(a, 1, "divf")?;
        Ok(Value::Float(decimal::op(
            &a[..1],
            &a[1..],
            decimal::Op::Div,
        )))
    });
    reg(t, "floor", |_, a| {
        Ok(Value::Float(
            to_float64(a.first().unwrap_or(&Value::Nil)).floor(),
        ))
    });
    reg(t, "ceil", |_, a| {
        Ok(Value::Float(
            to_float64(a.first().unwrap_or(&Value::Nil)).ceil(),
        ))
    });
    reg(t, "round", |_, a| {
        min_args(a, 2, "round")?;
        let round_on = a.get(2).map_or(0.5, to_float64);
        let val = to_float64(&a[0]);
        #[allow(clippy::cast_precision_loss)]
        let pow = 10f64.powf(iarg(a, 1)? as f64);
        let digit = pow * val;
        let div = digit.fract();
        let r = if div >= round_on {
            digit.ceil()
        } else {
            digit.floor()
        };
        Ok(Value::Float(r / pow))
    });
    reg(t, "randInt", |_, a| {
        use rand::RngExt as _;
        let (lo, hi) = (iarg(a, 0)?, iarg(a, 1)?);
        if hi <= lo {
            return Err(FuncError::msg("invalid argument to Intn"));
        }
        Ok(Value::Int(rand::rng().random_range(lo..hi)))
    });
    reg(t, "until", |_, a| {
        let n = iarg(a, 0)?;
        Ok(int_list(until_step(0, n, if n < 0 { -1 } else { 1 })))
    });
    reg(t, "untilStep", |_, a| {
        Ok(int_list(until_step(iarg(a, 0)?, iarg(a, 1)?, iarg(a, 2)?)))
    });
    reg(t, "seq", |_, a| {
        let p: Vec<i64> = a.iter().map(to_int64).collect();
        let v = match p.as_slice() {
            [end] => {
                let inc = if *end < 1 { -1 } else { 1 };
                until_step(1, end + inc, inc)
            }
            [start, end] => {
                let step = if end < start { -1 } else { 1 };
                until_step(*start, end + step, step)
            }
            [start, step, end] => {
                let inc = if end < start { -1 } else { 1 };
                if end < start && *step > 0 {
                    return Ok(Value::from(""));
                }
                until_step(*start, end + inc, *step)
            }
            _ => return Ok(Value::from("")),
        };
        Ok(Value::from(
            v.iter().map(i64::to_string).collect::<Vec<_>>().join(" "),
        ))
    });
    reg(t, "toDecimal", |_, a| {
        let s = strval(a.first().unwrap_or(&Value::Nil));
        Ok(Value::Int(i64::from_str_radix(&s, 8).unwrap_or(0)))
    });

    // --- defaults & flow
    reg(t, "default", |_, a| {
        min_args(a, 1, "default")?;
        match a.get(1) {
            Some(g) if !g.is_empty() => Ok(g.clone()),
            _ => Ok(a[0].clone()),
        }
    });
    reg(t, "empty", |_, a| {
        Ok(Value::Bool(a.first().is_none_or(Value::is_empty)))
    });
    reg(t, "coalesce", |_, a| {
        Ok(a.iter()
            .find(|v| !v.is_empty())
            .cloned()
            .unwrap_or_default())
    });
    reg(t, "all", |_, a| {
        Ok(Value::Bool(a.iter().all(|v| !v.is_empty())))
    });
    reg(t, "any", |_, a| {
        Ok(Value::Bool(a.iter().any(|v| !v.is_empty())))
    });
    reg(t, "ternary", |_, a| {
        nargs(a, 3, "ternary")?;
        match &a[2] {
            Value::Bool(b) => Ok(if *b { a[0].clone() } else { a[1].clone() }),
            other => Err(FuncError::msg(format!(
                "wrong type for value; expected bool; got {}",
                other.type_name()
            ))),
        }
    });
    reg(t, "fail", |_, a| Err(FuncError::Fail(sarg(a, 0))));
    reg(t, "fromJson", |_, a| {
        Ok(json::unmarshal(&sarg(a, 0)).unwrap_or_default())
    });
    reg(t, "mustFromJson", |_, a| {
        json::unmarshal(&sarg(a, 0)).map_err(FuncError::msg)
    });
    reg(t, "toJson", |_, a| {
        Ok(Value::from(
            json::marshal(a.first().unwrap_or(&Value::Nil)).unwrap_or_default(),
        ))
    });
    reg(t, "mustToJson", |_, a| {
        json::marshal(a.first().unwrap_or(&Value::Nil))
            .map(Value::from)
            .map_err(|e| FuncError::msg(e.0))
    });
    reg(t, "toPrettyJson", |_, a| {
        Ok(Value::from(
            json::encode(
                a.first().unwrap_or(&Value::Nil),
                json::EncodeOptions {
                    indent: Some("  "),
                    escape_html: true,
                },
            )
            .unwrap_or_default(),
        ))
    });
    reg(t, "mustToPrettyJson", |_, a| {
        json::encode(
            a.first().unwrap_or(&Value::Nil),
            json::EncodeOptions {
                indent: Some("  "),
                escape_html: true,
            },
        )
        .map(Value::from)
        .map_err(|e| FuncError::msg(e.0))
    });
    let raw: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        json::encode(
            a.first().unwrap_or(&Value::Nil),
            json::EncodeOptions {
                indent: None,
                escape_html: false,
            },
        )
        .map(Value::from)
        .map_err(|e| FuncError::msg(e.0))
    };
    reg(t, "toRawJson", raw);
    reg(t, "mustToRawJson", raw);
    let deep: fn(&mut Ctx<'_>, &[Value]) -> R =
        |_, a| Ok(a.first().map(Value::deep_copy).unwrap_or_default());
    reg(t, "deepCopy", deep);
    reg(t, "mustDeepCopy", deep);

    // --- reflection
    reg(t, "typeOf", |_, a| {
        Ok(Value::from(a.first().unwrap_or(&Value::Nil).type_name()))
    });
    reg(t, "typeIs", |_, a| {
        Ok(Value::Bool(
            sarg(a, 0) == a.get(1).unwrap_or(&Value::Nil).type_name(),
        ))
    });
    reg(t, "typeIsLike", |_, a| {
        let t = a.get(1).unwrap_or(&Value::Nil).type_name();
        let want = sarg(a, 0);
        Ok(Value::Bool(want == t || want == format!("*{t}")))
    });
    reg(t, "kindOf", |_, a| {
        Ok(Value::from(a.first().unwrap_or(&Value::Nil).kind_name()))
    });
    reg(t, "kindIs", |_, a| {
        Ok(Value::Bool(
            sarg(a, 0) == a.get(1).unwrap_or(&Value::Nil).kind_name(),
        ))
    });
    reg(t, "deepEqual", |_, a| {
        nargs(a, 2, "deepEqual")?;
        Ok(Value::Bool(a[0].deep_equal(&a[1])))
    });

    // --- lists
    let list: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| Ok(Value::from(a.to_vec()));
    reg(t, "list", list);
    reg(t, "tuple", list);
    let push: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        nargs(a, 2, "append")?;
        let mut l = list_arg(&a[0], "push")?.as_ref().clone();
        l.push(a[1].clone());
        Ok(Value::from(l))
    };
    for n in ["append", "push", "mustAppend", "mustPush"] {
        reg(t, n, push);
    }
    let prepend: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        nargs(a, 2, "prepend")?;
        let mut l = vec![a[1].clone()];
        l.extend(list_arg(&a[0], "prepend")?.iter().cloned());
        Ok(Value::from(l))
    };
    reg(t, "prepend", prepend);
    reg(t, "mustPrepend", prepend);
    let first: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        nargs(a, 1, "first")?;
        Ok(list_arg(&a[0], "find first")?
            .first()
            .cloned()
            .unwrap_or_default())
    };
    reg(t, "first", first);
    reg(t, "mustFirst", first);
    let last: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        nargs(a, 1, "last")?;
        Ok(list_arg(&a[0], "find last")?
            .last()
            .cloned()
            .unwrap_or_default())
    };
    reg(t, "last", last);
    reg(t, "mustLast", last);
    let rest: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        nargs(a, 1, "rest")?;
        let l = list_arg(&a[0], "find rest")?;
        Ok(if l.is_empty() {
            Value::Nil
        } else {
            Value::from(l[1..].to_vec())
        })
    };
    reg(t, "rest", rest);
    reg(t, "mustRest", rest);
    let initial: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        nargs(a, 1, "initial")?;
        let l = list_arg(&a[0], "find initial")?;
        Ok(if l.is_empty() {
            Value::Nil
        } else {
            Value::from(l[..l.len() - 1].to_vec())
        })
    };
    reg(t, "initial", initial);
    reg(t, "mustInitial", initial);
    let reverse: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        nargs(a, 1, "reverse")?;
        let mut l = list_arg(&a[0], "find reverse")?.as_ref().clone();
        l.reverse();
        Ok(Value::from(l))
    };
    reg(t, "reverse", reverse);
    reg(t, "mustReverse", reverse);
    let uniq: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        nargs(a, 1, "uniq")?;
        let mut out: Vec<Value> = Vec::new();
        for v in list_arg(&a[0], "find uniq")?.iter() {
            if !values_eq_list(&out, v) {
                out.push(v.clone());
            }
        }
        Ok(Value::from(out))
    };
    reg(t, "uniq", uniq);
    reg(t, "mustUniq", uniq);
    let without: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        min_args(a, 1, "without")?;
        let omit = &a[1..];
        Ok(Value::from(
            list_arg(&a[0], "find without")?
                .iter()
                .filter(|v| !values_eq_list(omit, v))
                .cloned()
                .collect::<Vec<_>>(),
        ))
    };
    reg(t, "without", without);
    reg(t, "mustWithout", without);
    let has: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        nargs(a, 2, "has")?;
        if a[1].is_nil() {
            return Ok(Value::Bool(false));
        }
        Ok(Value::Bool(values_eq_list(
            &list_arg(&a[1], "find has")?,
            &a[0],
        )))
    };
    reg(t, "has", has);
    reg(t, "mustHas", has);
    let compact: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        nargs(a, 1, "compact")?;
        Ok(Value::from(
            list_arg(&a[0], "compact")?
                .iter()
                .filter(|v| !v.is_empty())
                .cloned()
                .collect::<Vec<_>>(),
        ))
    };
    reg(t, "compact", compact);
    reg(t, "mustCompact", compact);
    let slice: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        min_args(a, 1, "slice")?;
        let l = list_arg(&a[0], "slice")?;
        let len = l.len();
        let start = a.get(1).map_or(0, to_int64);
        let end = a.get(2).map_or(i64::try_from(len).unwrap_or(0), to_int64);
        match (usize::try_from(start), usize::try_from(end)) {
            (Ok(s), Ok(e)) if s <= e && e <= len => Ok(Value::from(l[s..e].to_vec())),
            _ => Err(FuncError::msg(format!(
                "runtime error: slice bounds out of range [{start}:{end}]"
            ))),
        }
    };
    reg(t, "slice", slice);
    reg(t, "mustSlice", slice);
    reg(t, "concat", |_, a| {
        let mut out = Vec::new();
        for l in a {
            out.extend(list_arg(l, "concat")?.iter().cloned());
        }
        Ok(Value::from(out))
    });
    let chunk: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        nargs(a, 2, "chunk")?;
        let size = usize::try_from(iarg(a, 0)?).unwrap_or(0).max(1);
        let l = list_arg(&a[1], "chunk")?;
        Ok(Value::from(
            l.chunks(size)
                .map(|c| Value::from(c.to_vec()))
                .collect::<Vec<_>>(),
        ))
    };
    reg(t, "chunk", chunk);
    reg(t, "mustChunk", chunk);

    // --- dicts
    reg(t, "dict", |_, a| {
        let mut m = Map::new();
        let mut i = 0;
        while i < a.len() {
            let k = strval(&a[i]);
            m.insert(k, a.get(i + 1).cloned().unwrap_or_else(|| Value::from("")));
            i += 2;
        }
        Ok(Value::from(m))
    });
    reg(t, "get", |_, a| {
        nargs(a, 2, "get")?;
        Ok(dict_arg(a, 0)?
            .borrow()
            .get(&sarg(a, 1))
            .cloned()
            .unwrap_or_else(|| Value::from("")))
    });
    reg(t, "set", |_, a| {
        nargs(a, 3, "set")?;
        let m = dict_arg(a, 0)?;
        m.borrow_mut().insert(sarg(a, 1), a[2].clone());
        Ok(Value::Map(m))
    });
    reg(t, "unset", |_, a| {
        nargs(a, 2, "unset")?;
        let m = dict_arg(a, 0)?;
        m.borrow_mut().remove(&sarg(a, 1));
        Ok(Value::Map(m))
    });
    reg(t, "hasKey", |_, a| {
        nargs(a, 2, "hasKey")?;
        Ok(Value::Bool(
            dict_arg(a, 0)?.borrow().contains_key(&sarg(a, 1)),
        ))
    });
    reg(t, "pluck", |_, a| {
        min_args(a, 1, "pluck")?;
        let k = sarg(a, 0);
        let mut out = Vec::new();
        for i in 1..a.len() {
            if let Some(v) = dict_arg(a, i)?.borrow().get(&k) {
                out.push(v.clone());
            }
        }
        Ok(Value::from(out))
    });
    reg(t, "keys", |_, a| {
        let mut out = Vec::new();
        for i in 0..a.len() {
            out.extend(dict_arg(a, i)?.borrow().keys().cloned());
        }
        Ok(str_list(out))
    });
    reg(t, "values", |_, a| {
        nargs(a, 1, "values")?;
        Ok(Value::from(
            dict_arg(a, 0)?
                .borrow()
                .values()
                .cloned()
                .collect::<Vec<_>>(),
        ))
    });
    reg(t, "pick", |_, a| {
        min_args(a, 1, "pick")?;
        let d = dict_arg(a, 0)?;
        let d = d.borrow();
        let mut out = Map::new();
        for k in &a[1..] {
            let k = strval(k);
            if let Some(v) = d.get(&k) {
                out.insert(k, v.clone());
            }
        }
        Ok(Value::from(out))
    });
    reg(t, "omit", |_, a| {
        min_args(a, 1, "omit")?;
        let d = dict_arg(a, 0)?;
        let omit: Vec<String> = a[1..].iter().map(strval).collect();
        Ok(Value::from(
            d.borrow()
                .iter()
                .filter(|(k, _)| !omit.contains(k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect::<Map>(),
        ))
    });
    let merge: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        min_args(a, 1, "merge")?;
        let dst = dict_arg(a, 0)?;
        for i in 1..a.len() {
            let src = dict_arg(a, i)?.borrow().clone();
            mergo(&dst, &src, false);
        }
        Ok(Value::Map(dst))
    };
    reg(t, "merge", merge);
    reg(t, "mustMerge", merge);
    let merge_over: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        min_args(a, 1, "mergeOverwrite")?;
        let dst = dict_arg(a, 0)?;
        for i in 1..a.len() {
            let src = dict_arg(a, i)?.borrow().clone();
            mergo(&dst, &src, true);
        }
        Ok(Value::Map(dst))
    };
    reg(t, "mergeOverwrite", merge_over);
    reg(t, "mustMergeOverwrite", merge_over);
    reg(t, "dig", |_, a| {
        if a.len() < 3 {
            return Err(FuncError::msg("dig needs at least three arguments"));
        }
        let mut cur = dict_arg(a, a.len() - 1)?;
        let def = a[a.len() - 2].clone();
        let keys = &a[..a.len() - 2];
        for (i, k) in keys.iter().enumerate() {
            let Value::String(k) = k else {
                return Err(FuncError::msg(format!(
                    "interface conversion: interface {{}} is {}, not string",
                    k.type_name()
                )));
            };
            let step = cur.borrow().get(&**k).cloned();
            let Some(step) = step else { return Ok(def) };
            if i == keys.len() - 1 {
                return Ok(step);
            }
            cur = match step.resolved() {
                Value::Map(ref m) => m.clone(),
                other => {
                    return Err(FuncError::msg(format!(
                        "interface conversion: interface {{}} is {}, not map[string]interface {{}}",
                        other.type_name()
                    )));
                }
            };
        }
        Ok(def)
    });

    // --- semver
    reg(t, "semver", |_, a| {
        semver::Version::parse(&sarg(a, 0))
            .map(|v| Value::object(semver::VersionObject(v)))
            .map_err(FuncError::msg)
    });
    reg(t, "semverCompare", |_, a| {
        nargs(a, 2, "semverCompare")?;
        semver::matches(&sarg(a, 0), &sarg(a, 1))
            .map(Value::Bool)
            .map_err(FuncError::msg)
    });

    crypto::register(t);
    date::register(t);
    extra::register(t);
}

/// Go `strings.Replace(s, old, new, -1)`, including the empty-`old` case
/// (insert `new` around every rune).
fn go_replace(s: &str, old: &str, new: &str) -> String {
    if !old.is_empty() {
        return s.replace(old, new);
    }
    let mut out = String::from(new);
    for c in s.chars() {
        out.push(c);
        out.push_str(new);
    }
    out
}

fn go_b64_error(e: &base64::DecodeError) -> String {
    match e {
        base64::DecodeError::InvalidByte(i, _) | base64::DecodeError::InvalidLastSymbol(i, _) => {
            format!("illegal base64 data at input byte {i}")
        }
        _ => "illegal base64 data at input byte 0".into(),
    }
}

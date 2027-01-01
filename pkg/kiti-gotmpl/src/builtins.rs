// SPDX-License-Identifier: Apache-2.0
//! Go `text/template` built-in functions (`funcs.go`).
//!
//! `and`/`or` short-circuit and are evaluated by the executor; they are
//! registered here only so the parser knows them.

use std::fmt::Write as _;

use crate::error::FuncError;
use crate::gofmt::{is_print, sprint, sprintf, sprintln};
use crate::value::Value;
use crate::{Ctx, Templates};

type R = Result<Value, FuncError>;

pub(crate) fn register(t: &mut Templates) {
    t.add_func("and", |_, a| Ok(a.last().cloned().unwrap_or_default()));
    t.add_func("or", |_, a| Ok(a.last().cloned().unwrap_or_default()));
    t.add_func("not", |_, a| {
        want(a, 1, "not")?;
        Ok(Value::Bool(!a[0].is_true()))
    });
    t.add_func("len", |_, a| {
        want(a, 1, "len")?;
        length(&a[0])
    });
    t.add_func("index", |_, a| index(a));
    t.add_func("slice", |_, a| slice(a));
    t.add_func("print", |_, a| Ok(Value::from(sprint(a))));
    t.add_func("println", |_, a| Ok(Value::from(sprintln(a))));
    t.add_func("printf", |_, a| {
        let Some(Value::String(f)) = a.first() else {
            return Err(FuncError::msg("wrong type for value; expected string"));
        };
        Ok(Value::from(sprintf(f, &a[1..])))
    });
    t.add_func("eq", |_, a| {
        if a.is_empty() {
            return Err(FuncError::msg(
                "wrong number of args for eq: want at least 1 got 0",
            ));
        }
        eq(&a[0], &a[1..]).map(Value::Bool)
    });
    t.add_func("ne", |_, a| {
        want(a, 2, "ne")?;
        eq(&a[0], &a[1..2]).map(|b| Value::Bool(!b))
    });
    t.add_func("lt", |_, a| {
        want(a, 2, "lt")?;
        lt(&a[0], &a[1]).map(Value::Bool)
    });
    t.add_func("le", |_, a| {
        want(a, 2, "le")?;
        le(&a[0], &a[1]).map(Value::Bool)
    });
    t.add_func("gt", |_, a| {
        want(a, 2, "gt")?;
        le(&a[0], &a[1]).map(|b| Value::Bool(!b))
    });
    t.add_func("ge", |_, a| {
        want(a, 2, "ge")?;
        lt(&a[0], &a[1]).map(|b| Value::Bool(!b))
    });
    t.add_func("html", |_, a| Ok(Value::from(html_escape(&eval_args(a)))));
    t.add_func("js", |_, a| Ok(Value::from(js_escape(&eval_args(a)))));
    t.add_func("urlquery", |_, a| {
        Ok(Value::from(query_escape(&eval_args(a))))
    });
    t.add_func("call", |_: &mut Ctx<'_>, a: &[Value]| {
        let what = a
            .first()
            .map_or_else(|| "nil".to_string(), Value::type_name);
        Err(FuncError::msg(format!("non-function of type {what}")))
    });
}

fn want(a: &[Value], n: usize, name: &str) -> Result<(), FuncError> {
    if a.len() == n {
        Ok(())
    } else {
        Err(FuncError::msg(format!(
            "wrong number of args for {name}: want {n} got {}",
            a.len()
        )))
    }
}

fn eval_args(a: &[Value]) -> String {
    if let [Value::String(s)] = a {
        return s.to_string();
    }
    sprint(a)
}

fn length(v: &Value) -> R {
    match v.len() {
        Some(n) => Ok(Value::from(n)),
        None if v.is_nil() => Err(FuncError::msg("len of nil pointer")),
        None => Err(FuncError::msg(format!("len of type {}", v.type_name()))),
    }
}

fn index_arg(i: &Value, cap: usize) -> Result<usize, FuncError> {
    let x = match i {
        Value::Int(x) => *x,
        Value::Nil => return Err(FuncError::msg("cannot index slice/array with nil")),
        other => {
            return Err(FuncError::msg(format!(
                "cannot index slice/array with type {}",
                other.type_name()
            )));
        }
    };
    match usize::try_from(x) {
        Ok(u) if u <= cap => Ok(u),
        _ => Err(FuncError::msg(format!("index out of range: {x}"))),
    }
}

fn index(a: &[Value]) -> R {
    let Some(first) = a.first() else {
        return Err(FuncError::msg(
            "wrong number of args for index: want at least 1 got 0",
        ));
    };
    if first.is_nil() {
        return Err(FuncError::msg("index of untyped nil"));
    }
    let mut item = first.clone();
    for i in &a[1..] {
        item = match item.resolved() {
            Value::List(ref l) => {
                let x = index_arg(i, l.len())?;
                l.get(x)
                    .cloned()
                    .ok_or_else(|| FuncError::msg(format!("index out of range: {x}")))?
            }
            Value::String(ref s) => {
                let x = index_arg(i, s.len())?;
                Value::Int(i64::from(*s.as_bytes().get(x).ok_or_else(|| {
                    FuncError::msg(format!("index out of range: {x}"))
                })?))
            }
            Value::Map(ref m) => match i {
                Value::String(k) => m.borrow().get(&**k).cloned().unwrap_or_default(),
                Value::Nil => Value::Nil,
                other => {
                    return Err(FuncError::msg(format!(
                        "value has type {}; should be string",
                        other.type_name()
                    )));
                }
            },
            Value::Nil => return Err(FuncError::msg("index of nil pointer")),
            other => {
                return Err(FuncError::msg(format!(
                    "can't index item of type {}",
                    other.type_name()
                )));
            }
        };
    }
    Ok(item)
}

fn slice(a: &[Value]) -> R {
    let Some(first) = a.first() else {
        return Err(FuncError::msg(
            "wrong number of args for slice: want at least 1 got 0",
        ));
    };
    let item = first.resolved();
    let len = match &item {
        Value::List(l) => l.len(),
        Value::String(s) => s.len(),
        Value::Nil => return Err(FuncError::msg("slice of untyped nil")),
        other => {
            return Err(FuncError::msg(format!(
                "can't slice item of type {}",
                other.type_name()
            )));
        }
    };
    let idx = &a[1..];
    if idx.len() > 3 {
        return Err(FuncError::msg(format!(
            "too many slice indexes: {}",
            idx.len()
        )));
    }
    if idx.len() == 3 && matches!(item, Value::String(_)) {
        return Err(FuncError::msg("cannot 3-index slice a string"));
    }
    let mut ix = [0, len, len];
    for (k, v) in idx.iter().enumerate() {
        ix[k] = index_arg(v, len)?;
    }
    if ix[0] > ix[1] {
        return Err(FuncError::msg(format!(
            "invalid slice index: {} > {}",
            ix[0], ix[1]
        )));
    }
    if idx.len() == 3 && ix[1] > ix[2] {
        return Err(FuncError::msg(format!(
            "invalid slice index: {} > {}",
            ix[1], ix[2]
        )));
    }
    Ok(match item {
        Value::List(ref l) => Value::from(l[ix[0]..ix[1]].to_vec()),
        Value::String(ref s) => {
            let b = &s.as_bytes()[ix[0]..ix[1]];
            Value::from(String::from_utf8_lossy(b).into_owned())
        }
        _ => unreachable!("checked above"),
    })
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum BasicKind {
    Invalid,
    Bool,
    Int,
    Float,
    String,
}

fn basic_kind(v: &Value) -> BasicKind {
    match v.resolved() {
        Value::Bool(_) => BasicKind::Bool,
        Value::Int(_) => BasicKind::Int,
        Value::Float(_) => BasicKind::Float,
        Value::String(_) => BasicKind::String,
        _ => BasicKind::Invalid,
    }
}

const BAD_COMPARISON: &str = "incompatible types for comparison";
const BAD_COMPARISON_TYPE: &str = "invalid type for comparison";

/// Go `eq arg1 arg2...`.
pub(crate) fn eq(a1: &Value, rest: &[Value]) -> Result<bool, FuncError> {
    if rest.is_empty() {
        return Err(FuncError::msg("missing argument for comparison"));
    }
    let a1 = a1.resolved();
    let k1 = basic_kind(&a1);
    for a in rest {
        let a = a.resolved();
        let k2 = basic_kind(&a);
        let truth = if k1 == k2 {
            match (&a1, &a) {
                (Value::Bool(x), Value::Bool(y)) => x == y,
                (Value::Int(x), Value::Int(y)) => x == y,
                #[allow(clippy::float_cmp)]
                (Value::Float(x), Value::Float(y)) => x == y,
                (Value::String(x), Value::String(y)) => x == y,
                _ => {
                    // Non-basic kinds: only nil comparisons are allowed.
                    let n1 = a1.is_nil();
                    let n2 = a.is_nil();
                    if !n1 && !n2 {
                        return Err(FuncError::msg(format!(
                            "non-comparable types {}: {}, {}: {}",
                            crate::gofmt::sprint_value(&a1),
                            a1.type_name(),
                            a.type_name(),
                            crate::gofmt::sprint_value(&a)
                        )));
                    }
                    n1 == n2
                }
            }
        } else {
            if !a1.is_nil() && !a.is_nil() {
                return Err(FuncError::msg(BAD_COMPARISON));
            }
            false
        };
        if truth {
            return Ok(true);
        }
    }
    Ok(false)
}

fn lt(a: &Value, b: &Value) -> Result<bool, FuncError> {
    let (a, b) = (a.resolved(), b.resolved());
    let (k1, k2) = (basic_kind(&a), basic_kind(&b));
    if k1 == BasicKind::Invalid || k2 == BasicKind::Invalid {
        return Err(FuncError::msg(BAD_COMPARISON_TYPE));
    }
    if k1 != k2 {
        return Err(FuncError::msg(BAD_COMPARISON));
    }
    Ok(match (a, b) {
        (Value::Int(x), Value::Int(y)) => x < y,
        (Value::Float(x), Value::Float(y)) => x < y,
        (Value::String(ref x), Value::String(ref y)) => x < y,
        _ => return Err(FuncError::msg(BAD_COMPARISON_TYPE)),
    })
}

fn le(a: &Value, b: &Value) -> Result<bool, FuncError> {
    if lt(a, b)? {
        return Ok(true);
    }
    eq(a, std::slice::from_ref(b))
}

/// Go `template.HTMLEscapeString`.
pub(crate) fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\0' => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

/// Go `template.JSEscapeString`.
pub(crate) fn js_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '"' => out.push_str("\\\""),
            '<' => out.push_str("\\u003C"),
            '>' => out.push_str("\\u003E"),
            '&' => out.push_str("\\u0026"),
            '=' => out.push_str("\\u003D"),
            c if c.is_ascii() && (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c if !c.is_ascii() && !is_print(c) => {
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// Go `url.QueryEscape`.
pub(crate) fn query_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(b));
            }
            b' ' => out.push('+'),
            b => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

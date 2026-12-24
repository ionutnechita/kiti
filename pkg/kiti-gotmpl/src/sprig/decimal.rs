// SPDX-License-Identifier: Apache-2.0
//! Exact decimal arithmetic for sprig's `addf`/`subf`/`mulf`/`divf`, which
//! use `shopspring/decimal`: operands are converted from their shortest
//! decimal representation, so `addf 0.1 0.2` is exactly `0.3`.

use super::to_float64;
use crate::value::Value;

#[derive(Clone, Copy)]
pub(super) enum Op {
    Add,
    Sub,
    Mul,
    Div,
}

#[derive(Clone, Copy, Debug)]
struct Dec {
    m: i128,
    e: i32,
}

/// Division precision of `shopspring/decimal` (`DivisionPrecision`).
const DIV_PREC: i32 = 16;

fn from_f64(f: f64) -> Option<Dec> {
    if !f.is_finite() {
        return None;
    }
    if f == 0.0 {
        return Some(Dec { m: 0, e: 0 });
    }
    let s = format!("{f:e}");
    let (mant, exp) = s.split_once('e')?;
    let exp: i32 = exp.parse().ok()?;
    let neg = mant.starts_with('-');
    let digits: String = mant.chars().filter(char::is_ascii_digit).collect();
    let nd = i32::try_from(digits.len()).ok()?;
    let m: i128 = digits.parse().ok()?;
    Some(Dec {
        m: if neg { -m } else { m },
        e: exp - (nd - 1),
    })
}

fn pow10(n: i32) -> Option<i128> {
    10i128.checked_pow(u32::try_from(n).ok()?)
}

fn align(a: Dec, b: Dec) -> Option<(i128, i128, i32)> {
    let e = a.e.min(b.e);
    let am = a.m.checked_mul(pow10(a.e - e)?)?;
    let bm = b.m.checked_mul(pow10(b.e - e)?)?;
    Some((am, bm, e))
}

fn apply(a: Dec, b: Dec, op: Op) -> Option<Dec> {
    match op {
        Op::Add => {
            let (x, y, e) = align(a, b)?;
            Some(Dec {
                m: x.checked_add(y)?,
                e,
            })
        }
        Op::Sub => {
            let (x, y, e) = align(a, b)?;
            Some(Dec {
                m: x.checked_sub(y)?,
                e,
            })
        }
        Op::Mul => Some(Dec {
            m: a.m.checked_mul(b.m)?,
            e: a.e.checked_add(b.e)?,
        }),
        Op::Div => {
            if b.m == 0 {
                return None;
            }
            let k = a.e - b.e + DIV_PREC;
            let (n, d) = if k >= 0 {
                (a.m.checked_mul(pow10(k)?)?, b.m)
            } else {
                (a.m, b.m.checked_mul(pow10(-k)?)?)
            };
            let mut q = n / d;
            let r = n % d;
            if r.checked_abs()?.checked_mul(2)? >= d.checked_abs()? {
                q += if (n < 0) == (d < 0) { 1 } else { -1 };
            }
            Some(Dec { m: q, e: -DIV_PREC })
        }
    }
}

fn to_f64(d: Dec) -> f64 {
    format!("{}e{}", d.m, d.e).parse().unwrap_or(0.0)
}

fn float_op(a: f64, b: f64, op: Op) -> f64 {
    match op {
        Op::Add => a + b,
        Op::Sub => a - b,
        Op::Mul => a * b,
        Op::Div => a / b,
    }
}

/// Fold `rest` into `first` with `op`.
pub(super) fn op(first: &[Value], rest: &[Value], op: Op) -> f64 {
    let a = first.first().map_or(0.0, to_float64);
    let mut acc = from_f64(a);
    let mut facc = a;
    for v in rest {
        let x = to_float64(v);
        facc = float_op(facc, x, op);
        acc = match (acc, from_f64(x)) {
            (Some(p), Some(q)) => apply(p, q, op),
            _ => None,
        };
    }
    acc.map_or(facc, to_f64)
}

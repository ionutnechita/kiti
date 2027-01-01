// SPDX-License-Identifier: Apache-2.0
//! Go `fmt` and `strconv` formatting for [`Value`]s.
//!
//! Output matches Go byte for byte for the verbs templates use:
//! `%v %s %d %q %t %f %e %g %x %X %o %b %c %U %T %%`, flags `+ - # 0 space`,
//! widths and precisions (including `*`), and Go's error forms
//! (`%!d(string=x)`, `%!v(MISSING)`, `%!(EXTRA ...)`).

use std::fmt::Write as _;

use crate::value::Value;

/// `fmt.Sprint(v)` of a single operand (`%v`).
pub fn sprint_value(v: &Value) -> String {
    let mut out = String::new();
    print_value(&mut out, v, 'v', &Flags::default(), 0);
    out
}

/// `fmt.Sprint(args...)`: operands are separated by a space when neither
/// side is a string.
pub fn sprint(args: &[Value]) -> String {
    let mut out = String::new();
    for (i, a) in args.iter().enumerate() {
        let is_string = matches!(a, Value::String(_));
        if i > 0 && !is_string && !matches!(args[i - 1], Value::String(_)) {
            out.push(' ');
        }
        print_value(&mut out, a, 'v', &Flags::default(), 0);
    }
    out
}

/// `fmt.Sprintln(args...)`: always space-separated, newline-terminated.
pub fn sprintln(args: &[Value]) -> String {
    let mut out = String::new();
    for (i, a) in args.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        print_value(&mut out, a, 'v', &Flags::default(), 0);
    }
    out.push('\n');
    out
}

#[derive(Clone, Debug, Default)]
#[allow(clippy::struct_excessive_bools)] // mirrors Go's fmt flags
struct Flags {
    plus: bool,
    minus: bool,
    sharp: bool,
    space: bool,
    zero: bool,
    width: Option<usize>,
    prec: Option<usize>,
}

/// `fmt.Sprintf(format, args...)`.
pub fn sprintf(format: &str, args: &[Value]) -> String {
    let mut out = String::new();
    let mut argi = 0usize;
    let mut chars = format.char_indices().peekable();
    while let Some((_, c)) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let mut f = Flags::default();
        // flags
        while let Some(&(_, c)) = chars.peek() {
            match c {
                '#' => f.sharp = true,
                '0' => f.zero = true,
                '+' => f.plus = true,
                '-' => f.minus = true,
                ' ' => f.space = true,
                _ => break,
            }
            chars.next();
        }
        // width
        if chars.peek().is_some_and(|&(_, c)| c == '*') {
            chars.next();
            match args.get(argi) {
                Some(Value::Int(n)) => {
                    let n = *n;
                    if n < 0 {
                        f.minus = true;
                    }
                    f.width = usize::try_from(n.unsigned_abs()).ok();
                }
                _ => out.push_str("%!(BADWIDTH)"),
            }
            argi += 1;
        } else {
            f.width = parse_num(&mut chars);
        }
        // precision
        if chars.peek().is_some_and(|&(_, c)| c == '.') {
            chars.next();
            if chars.peek().is_some_and(|&(_, c)| c == '*') {
                chars.next();
                match args.get(argi) {
                    Some(Value::Int(n)) if *n >= 0 => f.prec = usize::try_from(*n).ok(),
                    _ => out.push_str("%!(BADPREC)"),
                }
                argi += 1;
            } else {
                f.prec = Some(parse_num(&mut chars).unwrap_or(0));
            }
        }
        if f.minus {
            f.zero = false;
        }
        let Some((_, verb)) = chars.next() else {
            out.push_str("%!(NOVERB)");
            break;
        };
        if verb == '%' {
            out.push('%');
            continue;
        }
        if verb == 'v' {
            // `%+v` only names struct fields; numbers get no sign.
            f.plus = false;
        }
        let Some(arg) = args.get(argi) else {
            let _ = write!(out, "%!{verb}(MISSING)");
            continue;
        };
        argi += 1;
        print_arg(&mut out, arg, verb, &f);
    }
    if argi < args.len() {
        out.push_str("%!(EXTRA ");
        for (i, a) in args[argi..].iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&a.type_name());
            out.push('=');
            print_value(&mut out, a, 'v', &Flags::default(), 0);
        }
        out.push(')');
    }
    out
}

fn parse_num(chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>) -> Option<usize> {
    let mut n: Option<usize> = None;
    while let Some(&(_, c)) = chars.peek() {
        let Some(d) = c.to_digit(10) else { break };
        n = Some(n.unwrap_or(0).saturating_mul(10).saturating_add(d as usize));
        chars.next();
    }
    n
}

fn print_arg(out: &mut String, arg: &Value, verb: char, f: &Flags) {
    match verb {
        'T' => {
            pad(out, &arg.type_name(), f);
        }
        'p' => bad_verb(out, verb, arg),
        _ => print_value(out, arg, verb, f, 0),
    }
}

fn bad_verb(out: &mut String, verb: char, arg: &Value) {
    let _ = write!(out, "%!{verb}(");
    if let Value::Nil = arg {
        out.push_str("<nil>");
    } else {
        out.push_str(&arg.type_name());
        out.push('=');
        print_value(out, arg, 'v', &Flags::default(), 0);
    }
    out.push(')');
}

fn print_value(out: &mut String, v: &Value, verb: char, f: &Flags, depth: usize) {
    let Some(_level) = crate::nesting::enter() else {
        return;
    };
    match v {
        Value::Nil => match verb {
            'v' => pad(out, "<nil>", f),
            _ => bad_verb(out, verb, v),
        },
        Value::Bool(b) => match verb {
            't' | 'v' => pad(out, if *b { "true" } else { "false" }, f),
            _ => bad_verb(out, verb, v),
        },
        Value::Int(i) => fmt_int(out, *i, verb, f, v),
        Value::Float(x) => fmt_float_verb(out, *x, verb, f, v),
        Value::String(s) => fmt_string(out, s, verb, f, v),
        Value::List(l) => {
            if depth > 0 && matches!(verb, 'v') && f.sharp {
                // Go-syntax nested formatting is not supported; fall through.
            }
            out.push('[');
            for (i, item) in l.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                print_value(out, item, verb, f, depth + 1);
            }
            out.push(']');
        }
        Value::Map(m) => {
            out.push_str("map[");
            for (i, (k, val)) in m.borrow().iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                fmt_string(out, k, verb, f, &Value::from(k.as_str()));
                out.push(':');
                print_value(out, val, verb, f, depth + 1);
            }
            out.push(']');
        }
        Value::Object(o) => match verb {
            'v' | 's' | 'q' | 'x' | 'X' => {
                let s = o.format();
                fmt_string(out, &s, verb, f, v);
            }
            _ => match o.data() {
                Some(d) => print_value(out, &d, verb, f, depth),
                None => bad_verb(out, verb, v),
            },
        },
    }
}

/// Pad `s` to the width with spaces (or zeros when `zero` is set and the
/// caller allows it).
fn pad(out: &mut String, s: &str, f: &Flags) {
    let Some(w) = f.width else {
        out.push_str(s);
        return;
    };
    let n = s.chars().count();
    if n >= w {
        out.push_str(s);
        return;
    }
    let fill = w - n;
    if f.minus {
        out.push_str(s);
        out.extend(std::iter::repeat_n(' ', fill));
    } else {
        let c = if f.zero { '0' } else { ' ' };
        out.extend(std::iter::repeat_n(c, fill));
        out.push_str(s);
    }
}

fn fmt_string(out: &mut String, s: &str, verb: char, f: &Flags, v: &Value) {
    match verb {
        'v' | 's' => {
            let s = match f.prec {
                Some(p) => s.chars().take(p).collect::<String>(),
                None => s.to_string(),
            };
            if verb == 'v' && f.sharp {
                pad(out, &quote(&s), f);
            } else {
                pad(out, &s, f);
            }
        }
        'q' => {
            let s = match f.prec {
                Some(p) => s.chars().take(p).collect::<String>(),
                None => s.to_string(),
            };
            if f.sharp && can_backquote(&s) {
                pad(out, &format!("`{s}`"), f);
            } else if f.plus {
                pad(out, &quote_ascii(&s), f);
            } else {
                pad(out, &quote(&s), f);
            }
        }
        'x' | 'X' => {
            let mut h = String::new();
            let bytes = s.as_bytes();
            let bytes = match f.prec {
                Some(p) if p < bytes.len() => &bytes[..p],
                _ => bytes,
            };
            for (i, b) in bytes.iter().enumerate() {
                if f.space && i > 0 {
                    h.push(' ');
                }
                if f.sharp && (f.space || i == 0) {
                    h.push_str(if verb == 'x' { "0x" } else { "0X" });
                }
                if verb == 'x' {
                    let _ = write!(h, "{b:02x}");
                } else {
                    let _ = write!(h, "{b:02X}");
                }
            }
            pad(out, &h, f);
        }
        _ => bad_verb(out, verb, v),
    }
}

fn fmt_int(out: &mut String, i: i64, verb: char, f: &Flags, v: &Value) {
    let neg = i < 0;
    let u = i.unsigned_abs();
    let digits = match verb {
        'v' | 'd' => u.to_string(),
        'b' => format!("{u:b}"),
        'o' | 'O' => format!("{u:o}"),
        'x' => format!("{u:x}"),
        'X' => format!("{u:X}"),
        'c' => {
            let c = u32::try_from(i)
                .ok()
                .and_then(char::from_u32)
                .unwrap_or('\u{FFFD}');
            pad(out, &c.to_string(), f);
            return;
        }
        'q' => {
            let c = u32::try_from(i)
                .ok()
                .and_then(char::from_u32)
                .unwrap_or('\u{FFFD}');
            pad(out, &quote_rune(c), f);
            return;
        }
        'U' => {
            let mut s = format!("U+{u:04X}");
            if f.sharp
                && let Some(c) = u32::try_from(i).ok().and_then(char::from_u32)
                && is_print(c)
            {
                let _ = write!(s, " '{c}'");
            }
            pad(out, &s, f);
            return;
        }
        _ => {
            bad_verb(out, verb, v);
            return;
        }
    };
    let mut digits = digits;
    // precision: minimum number of digits
    let mut prec = f.prec;
    if f.zero
        && f.prec.is_none()
        && let Some(w) = f.width
        && !f.minus
    {
        let mut w = w;
        if neg || f.plus || f.space {
            w = w.saturating_sub(1);
        }
        prec = Some(w);
    }
    if let Some(p) = f.prec
        && p == 0
        && u == 0
    {
        // Go prints nothing for a zero value with zero precision.
        digits.clear();
    }
    if let Some(p) = prec
        && digits.len() < p
    {
        digits = "0".repeat(p - digits.len()) + &digits;
    }
    let mut s = String::new();
    if neg {
        s.push('-');
    } else if f.plus {
        s.push('+');
    } else if f.space {
        s.push(' ');
    }
    if f.sharp {
        match verb {
            'b' => s.push_str("0b"),
            'o' if !digits.starts_with('0') => s.push('0'),
            'x' => s.push_str("0x"),
            'X' => s.push_str("0X"),
            _ => {}
        }
    }
    if verb == 'O' {
        s.push_str("0o");
    }
    s.push_str(&digits);
    let f2 = Flags {
        zero: false,
        ..f.clone()
    };
    pad(out, &s, &f2);
}

fn fmt_float_verb(out: &mut String, x: f64, verb: char, f: &Flags, v: &Value) {
    let (fmt_c, prec) = match verb {
        'v' => ('g', None),
        'g' | 'G' => (verb, f.prec),
        'e' | 'E' | 'f' => (verb, Some(f.prec.unwrap_or(6))),
        'F' => ('f', Some(f.prec.unwrap_or(6))),
        'x' | 'X' | 'b' => {
            // Hex/binary float formats are not used by templates.
            bad_verb(out, verb, v);
            return;
        }
        _ => {
            bad_verb(out, verb, v);
            return;
        }
    };
    let mut num = format_float(x, fmt_c, prec.map(|p| i32::try_from(p).unwrap_or(i32::MAX)));
    if num == "NaN" || num.ends_with("Inf") {
        if f.plus && !num.starts_with(['+', '-']) && num != "NaN" {
            num.insert(0, '+');
        } else if f.space && !num.starts_with('-') && num != "NaN" {
            num.insert(0, ' ');
        }
        let f2 = Flags {
            zero: false,
            ..f.clone()
        };
        pad(out, &num, &f2);
        return;
    }
    if f.sharp {
        num = sharp_float(&num, verb, prec);
    }
    let (sign, body) = match num.strip_prefix('-') {
        Some(b) => ("-", b.to_string()),
        None if f.plus => ("+", num.clone()),
        None if f.space => (" ", num.clone()),
        None => ("", num.clone()),
    };
    if f.zero
        && let Some(w) = f.width
        && w > sign.len() + body.len()
    {
        out.push_str(sign);
        out.extend(std::iter::repeat_n('0', w - sign.len() - body.len()));
        out.push_str(&body);
        return;
    }
    let f2 = Flags {
        zero: false,
        ..f.clone()
    };
    pad(out, &format!("{sign}{body}"), &f2);
}

/// `#` flag on floats: keep the decimal point (and trailing zeros for %g).
fn sharp_float(num: &str, verb: char, prec: Option<usize>) -> String {
    let mut digits: i64 = match verb {
        'v' | 'g' | 'G' => prec.map_or(6, |p| i64::try_from(p).unwrap_or(6)),
        _ => 0,
    };
    let (mut body, tail) = match num.find(['e', 'E']) {
        Some(i) => (num[..i].to_string(), num[i..].to_string()),
        None => (num.to_string(), String::new()),
    };
    let has_point = body.contains('.');
    let mut saw_nonzero = false;
    for c in body.chars() {
        if c.is_ascii_digit() {
            if c != '0' {
                saw_nonzero = true;
            }
            if saw_nonzero {
                digits -= 1;
            }
        }
    }
    if !has_point {
        if body.trim_start_matches('-') == "0" {
            digits -= 1;
        }
        body.push('.');
    }
    while digits > 0 {
        body.push('0');
        digits -= 1;
    }
    body + &tail
}

/// Shortest decimal digits and decimal point position of a finite,
/// non-negative float: value = 0.DIGITS × 10^dp.
fn shortest_digits(x: f64) -> (Vec<u8>, i32) {
    if x == 0.0 {
        return (vec![], 0);
    }
    let s = format!("{x:e}");
    decompose_exp(&s)
}

/// Digits rounded to `n` significant digits (n ≥ 1), trailing zeros trimmed.
fn sig_digits(x: f64, n: usize) -> (Vec<u8>, i32) {
    if x == 0.0 {
        return (vec![], 0);
    }
    let s = format!("{x:.prec$e}", prec = n - 1);
    decompose_exp(&s)
}

fn decompose_exp(s: &str) -> (Vec<u8>, i32) {
    let (mant, exp) = s.split_once('e').unwrap_or((s, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let mut digits: Vec<u8> = mant
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b - b'0')
        .collect();
    while digits.last() == Some(&0) {
        digits.pop();
    }
    if digits.is_empty() {
        return (vec![], 0);
    }
    (digits, exp + 1)
}

/// Go `strconv.FormatFloat(x, fmt, prec, 64)` for `fmt` in `e E f g G`;
/// `prec` `None` means shortest (`-1`).
pub fn format_float(x: f64, fmt_c: char, prec: Option<i32>) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 {
            "+Inf".into()
        } else {
            "-Inf".into()
        };
    }
    let neg = x.is_sign_negative();
    let a = x.abs();
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    match fmt_c {
        'f' => {
            if let Some(p) = prec {
                let _ = write!(out, "{a:.p$}", p = usize::try_from(p).unwrap_or(0));
            } else {
                let (d, dp) = shortest_digits(a);
                let nd = i32::try_from(d.len()).unwrap_or(0);
                fmt_f(&mut out, &d, dp, (nd - dp).max(0));
            }
            out
        }
        'e' | 'E' => {
            let (d, dp, p) = if let Some(p) = prec {
                let (d, dp) = sig_digits(a, usize::try_from(p).unwrap_or(0) + 1);
                (d, dp, p)
            } else {
                let (d, dp) = shortest_digits(a);
                let nd = i32::try_from(d.len()).unwrap_or(1);
                (d, dp, (nd - 1).max(0))
            };
            fmt_e(&mut out, &d, dp, p, fmt_c);
            out
        }
        _ => {
            // 'g' / 'G'
            let shortest = prec.is_none();
            let (d, dp, mut p) = if let Some(p) = prec {
                let p = if p == 0 { 1 } else { p };
                let (d, dp) = sig_digits(a, usize::try_from(p).unwrap_or(1));
                (d, dp, p)
            } else {
                let (d, dp) = shortest_digits(a);
                let nd = i32::try_from(d.len()).unwrap_or(0);
                (d, dp, nd)
            };
            let nd = i32::try_from(d.len()).unwrap_or(0);
            let (d, dp, nd) = if nd == 0 {
                (vec![0u8], 1, 1)
            } else {
                (d, dp, nd)
            };
            let mut eprec = p;
            if eprec > nd && nd >= dp {
                eprec = nd;
            }
            if shortest {
                eprec = 6;
            }
            let exp = dp - 1;
            if exp < -4 || exp >= eprec {
                if p > nd {
                    p = nd;
                }
                let e = if fmt_c == 'G' { 'E' } else { 'e' };
                fmt_e(&mut out, &d, dp, p - 1, e);
                return out;
            }
            if p > dp {
                p = nd;
            }
            fmt_f(&mut out, &d, dp, (p - dp).max(0));
            out
        }
    }
}

fn digit_at(d: &[u8], i: i32) -> char {
    usize::try_from(i)
        .ok()
        .and_then(|i| d.get(i))
        .map_or('0', |&b| char::from(b'0' + b))
}

fn fmt_e(out: &mut String, d: &[u8], dp: i32, prec: i32, e: char) {
    out.push(digit_at(d, 0));
    if prec > 0 {
        out.push('.');
        for i in 1..=prec {
            out.push(digit_at(d, i));
        }
    }
    out.push(e);
    let exp = if d.is_empty() { 0 } else { dp - 1 };
    if exp < 0 {
        out.push('-');
    } else {
        out.push('+');
    }
    let ea = exp.unsigned_abs();
    if ea < 10 {
        out.push('0');
    }
    let _ = write!(out, "{ea}");
}

fn fmt_f(out: &mut String, d: &[u8], dp: i32, prec: i32) {
    if dp > 0 {
        for i in 0..dp {
            out.push(digit_at(d, i));
        }
    } else {
        out.push('0');
    }
    if prec > 0 {
        out.push('.');
        for i in 0..prec {
            out.push(digit_at(d, dp + i));
        }
    }
}

/// Go `unicode.IsPrint`, approximated with Rust's character tables:
/// graphic characters plus ASCII space.
pub fn is_print(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    if c.is_control() || c.is_whitespace() {
        return false;
    }
    let u = u32::from(c);
    !matches!(u,
        0x00AD | 0x0600..=0x0605 | 0x061C | 0x06DD | 0x070F | 0x180E
        | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x206F | 0xFEFF
        | 0xFFF9..=0xFFFB | 0xE000..=0xF8FF | 0xF_0000..=0x10_FFFF
        | 0xFFFE | 0xFFFF | 0xD800..=0xDFFF)
}

fn quote_with(s: &str, quote: char, ascii_only: bool) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
        push_escaped(&mut out, c, quote, ascii_only);
    }
    out.push(quote);
    out
}

fn push_escaped(out: &mut String, c: char, quote: char, ascii_only: bool) {
    if c == quote || c == '\\' {
        out.push('\\');
        out.push(c);
        return;
    }
    if ascii_only {
        if c.is_ascii() && is_print(c) {
            out.push(c);
            return;
        }
    } else if is_print(c) {
        out.push(c);
        return;
    }
    match c {
        '\x07' => out.push_str("\\a"),
        '\x08' => out.push_str("\\b"),
        '\x0c' => out.push_str("\\f"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        '\x0b' => out.push_str("\\v"),
        c if (c as u32) < 0x20 || c as u32 == 0x7f => {
            let _ = write!(out, "\\x{:02x}", c as u32);
        }
        c if (c as u32) < 0x10000 => {
            let _ = write!(out, "\\u{:04x}", c as u32);
        }
        c => {
            let _ = write!(out, "\\U{:08x}", c as u32);
        }
    }
}

/// Go `strconv.Quote`.
pub fn quote(s: &str) -> String {
    quote_with(s, '"', false)
}

/// Go `strconv.QuoteToASCII`.
pub fn quote_ascii(s: &str) -> String {
    quote_with(s, '"', true)
}

/// Go `strconv.QuoteRune`.
pub fn quote_rune(c: char) -> String {
    let mut out = String::from("'");
    push_escaped(&mut out, c, '\'', false);
    out.push('\'');
    out
}

fn can_backquote(s: &str) -> bool {
    s.chars()
        .all(|c| c != '`' && c != '\u{FEFF}' && (c == '\t' || !c.is_control()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_like_go() {
        let cases = [
            (1.0, "1"),
            (1.5, "1.5"),
            (1e6, "1e+06"),
            (123_456.0, "123456"),
            (1_234_567.0, "1.234567e+06"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (-2.5, "-2.5"),
            (0.0, "0"),
            (1e21, "1e+21"),
            (100.0, "100"),
        ];
        for (x, want) in cases {
            assert_eq!(format_float(x, 'g', None), want, "{x}");
        }
        assert_eq!(format_float(3.25159, 'f', Some(2)), "3.25");
        assert_eq!(format_float(1234.5678, 'e', Some(3)), "1.235e+03");
        assert_eq!(format_float(1e10, 'g', Some(3)), "1e+10");
        assert_eq!(format_float(1.0, 'g', Some(3)), "1");
        assert_eq!(format_float(2.0, 'f', None), "2");
    }

    #[test]
    fn printf_like_go() {
        let s = |x: &str| Value::from(x);
        assert_eq!(sprintf("%s-%d", &[s("a"), Value::Int(3)]), "a-3");
        assert_eq!(
            sprintf(
                "%05d|%-4d|%x",
                &[Value::Int(-42), Value::Int(7), Value::Int(255)]
            ),
            "-0042|7   |ff"
        );
        assert_eq!(sprintf("%q", &[s("a\"b\n")]), "\"a\\\"b\\n\"");
        assert_eq!(sprintf("%d", &[s("x")]), "%!d(string=x)");
        assert_eq!(sprintf("%d %d", &[Value::Int(1)]), "1 %!d(MISSING)");
        assert_eq!(
            sprintf("%d", &[Value::Int(1), s("x")]),
            "1%!(EXTRA string=x)"
        );
        assert_eq!(sprintf("%v", &[Value::Nil]), "<nil>");
        assert_eq!(sprintf("%s", &[Value::Nil]), "%!s(<nil>)");
        assert_eq!(sprintf("%.2f%%", &[Value::Float(12.345)]), "12.35%");
        assert_eq!(
            sprintf("%T %T", &[Value::Float(1.0), Value::new_map()]),
            "float64 map[string]interface {}"
        );
        assert_eq!(sprintf("%6.2f|", &[Value::Float(3.25159)]), "  3.25|");
        let list = Value::from(vec![s("a"), Value::Int(1)]);
        assert_eq!(sprint_value(&list), "[a 1]");
        assert_eq!(
            sprint(&[Value::Int(1), Value::Int(2), s("x"), Value::Int(3)]),
            "1 2x3"
        );
    }
}

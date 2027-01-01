// SPDX-License-Identifier: Apache-2.0
//! YAML with Helm's semantics.
//!
//! Helm reads YAML through a JSON round trip (`sigs.k8s.io/yaml` over a
//! YAML 1.1 decoder): plain scalars resolve with YAML 1.1 rules (`yes`,
//! `on`, `0777`, `1_000` ...), every number becomes a `float64`, and map
//! keys become strings. Output (`toYaml`) also goes through JSON and is
//! emitted with the YAML 1.1 emitter's block style, quoting rules, key order
//! and 80-column line folding; [`to_yaml`] reproduces that byte for byte.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::LazyLock;

use granit_parser::{Event, Options, Parser, ScalarStyle};
use kiti_gotmpl::{Value, json};
use regex::Regex;

/// A YAML decoding error.
#[derive(Debug, Clone)]
pub struct YamlError {
    pub message: String,
    pub line: usize,
}

impl std::fmt::Display for YamlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.line > 0 {
            write!(f, "yaml: line {}: {}", self.line, self.message)
        } else {
            write!(f, "yaml: {}", self.message)
        }
    }
}

/// A YAML 1.1 scalar resolution result.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Scalar {
    Null,
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(f64),
    Str,
    /// A timestamp: decoded as a string, but quoted when encoding.
    Timestamp,
    Merge,
}

static YAML_FLOAT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[-+]?(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)?$").expect("regex")
});
static BASE60: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[-+]?[0-9][0-9_]*(?::[0-5]?[0-9])+(?:\.[0-9_]*)?$").expect("regex")
});
static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^([0-9]{4})-([0-9]{1,2})-([0-9]{1,2})(?:(?:([Tt])|( ))([0-9]{1,2}):([0-9]{1,2}):([0-9]{1,2})(\.[0-9]+)?(Z|[+-][0-9]{2}:[0-9]{2})?)?$",
    )
    .expect("regex")
});

fn is_timestamp(s: &str) -> bool {
    let Some(c) = TIMESTAMP.captures(s) else {
        return false;
    };
    let num = |i: usize| {
        c.get(i)
            .map_or(0, |m| m.as_str().parse::<u32>().unwrap_or(99))
    };
    let (y, mo, d) = (num(1), num(2), num(3));
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let dim = match mo {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    if d == 0 || d > dim {
        return false;
    }
    if c.get(6).is_some() {
        if num(6) > 23 || num(7) > 59 || num(8) > 59 {
            return false;
        }
        // The `T` layouts require a zone; the space layout forbids one.
        let has_zone = c.get(10).is_some();
        if c.get(4).is_some() != has_zone {
            return false;
        }
    }
    true
}

/// Go `strconv.ParseInt(s, 0, 64)` / `ParseUint`.
fn parse_int_base0(s: &str) -> (Option<i64>, Option<u64>) {
    let (neg, rest) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let lower = rest.to_ascii_lowercase();
    let (base, digits) = if let Some(d) = lower.strip_prefix("0x") {
        (16, d)
    } else if let Some(d) = lower.strip_prefix("0o") {
        (8, d)
    } else if let Some(d) = lower.strip_prefix("0b") {
        (2, d)
    } else if lower.len() > 1 && lower.starts_with('0') {
        (8, &lower[1..])
    } else {
        (10, lower.as_str())
    };
    if digits.is_empty() || digits.starts_with(['+', '-']) {
        return (None, None);
    }
    let Ok(u) = u64::from_str_radix(digits, base) else {
        return (None, None);
    };
    if neg {
        let i = if i64::try_from(u).is_ok() {
            Some(-(u.cast_signed()))
        } else if u == i64::MAX as u64 + 1 {
            Some(i64::MIN)
        } else {
            None
        };
        (i, None)
    } else {
        (i64::try_from(u).ok(), Some(u))
    }
}

/// YAML 1.1 implicit resolution of a plain scalar (go-yaml v2 `resolve`).
pub(crate) fn resolve(s: &str) -> Scalar {
    match s {
        "y" | "Y" | "yes" | "Yes" | "YES" | "true" | "True" | "TRUE" | "on" | "On" | "ON" => {
            return Scalar::Bool(true);
        }
        "n" | "N" | "no" | "No" | "NO" | "false" | "False" | "FALSE" | "off" | "Off" | "OFF" => {
            return Scalar::Bool(false);
        }
        "" | "~" | "null" | "Null" | "NULL" => return Scalar::Null,
        ".nan" | ".NaN" | ".NAN" => return Scalar::Float(f64::NAN),
        ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" => {
            return Scalar::Float(f64::INFINITY);
        }
        "-.inf" | "-.Inf" | "-.INF" => return Scalar::Float(f64::NEG_INFINITY),
        _ => {}
    }
    let first = s.as_bytes()[0];
    match first {
        b'.' => {
            if let Ok(f) = s.parse::<f64>()
                && !s[1..].starts_with(|c: char| c.is_ascii_alphabetic())
            {
                return Scalar::Float(f);
            }
            Scalar::Str
        }
        b'0'..=b'9' | b'+' | b'-' => {
            if is_timestamp(s) {
                return Scalar::Timestamp;
            }
            let plain = s.replace('_', "");
            let (i, u) = parse_int_base0(&plain);
            if let Some(i) = i {
                return Scalar::Int(i);
            }
            if let Some(u) = u {
                return Scalar::Uint(u);
            }
            if YAML_FLOAT.is_match(&plain)
                && let Ok(f) = plain.parse::<f64>()
            {
                return Scalar::Float(f);
            }
            if let Some(b) = plain.strip_prefix("0b")
                && let Ok(i) = i64::from_str_radix(b, 2)
            {
                return Scalar::Int(i);
            }
            if let Some(b) = plain.strip_prefix("-0b")
                && let Ok(i) = i64::from_str_radix(b, 2)
            {
                return Scalar::Int(-i);
            }
            Scalar::Str
        }
        b'<' if s == "<<" => Scalar::Merge,
        _ => Scalar::Str,
    }
}

// ---------------------------------------------------------------------------
// Decoding

/// Most nodes a document may expand to through aliases.
const MAX_NODES: usize = 4_000_000;
/// Deepest collection nesting accepted.
const MAX_DEPTH: usize = 1000;

struct Decoder<'a> {
    events: Vec<(Event<'a>, usize)>,
    i: usize,
    /// Anchored values with the number of nodes they expand to.
    anchors: HashMap<usize, (Value, usize, usize)>,
    nodes: usize,
    depth: usize,
    /// Deepest level of the node being decoded, aliased values included.
    deepest: usize,
}

fn err(message: impl Into<String>, line: usize) -> YamlError {
    YamlError {
        message: message.into(),
        line,
    }
}

fn number(f: f64, line: usize) -> Result<Value, YamlError> {
    if f.is_finite() {
        Ok(Value::Float(f))
    } else {
        Err(err(
            format!(
                "error converting YAML to JSON: json: unsupported value: {}",
                kiti_gotmpl::gofmt::format_float(f, 'g', None)
            ),
            line,
        ))
    }
}

#[allow(clippy::cast_precision_loss)]
fn scalar_value(
    text: &str,
    style: ScalarStyle,
    tag: Option<(&str, &str)>,
    line: usize,
) -> Result<Value, YamlError> {
    let core = tag.and_then(|(h, s)| (h == "tag:yaml.org,2002:").then_some(s));
    if let Some(t) = core {
        return match t {
            "binary" => Ok(Value::from(text.split_whitespace().collect::<String>())),
            "null" => Ok(Value::Nil),
            "bool" => match resolve(text) {
                Scalar::Bool(b) => Ok(Value::Bool(b)),
                _ => Err(err(
                    format!("cannot decode !!str `{text}` as a !!bool"),
                    line,
                )),
            },
            "int" => match resolve(text) {
                Scalar::Int(i) => number(i as f64, line),
                Scalar::Uint(u) => number(u as f64, line),
                _ => Err(err(
                    format!("cannot decode !!str `{text}` as a !!int"),
                    line,
                )),
            },
            "float" => match resolve(text) {
                Scalar::Int(i) => number(i as f64, line),
                Scalar::Uint(u) => number(u as f64, line),
                Scalar::Float(f) => number(f, line),
                _ => Err(err(
                    format!("cannot decode !!str `{text}` as a !!float"),
                    line,
                )),
            },
            // `str`, `timestamp` (kept as text) and unknown tags.
            _ => Ok(Value::from(text)),
        };
    }
    if tag.is_some() || style != ScalarStyle::Plain {
        return Ok(Value::from(text));
    }
    match resolve(text) {
        Scalar::Null => Ok(Value::Nil),
        Scalar::Bool(b) => Ok(Value::Bool(b)),
        Scalar::Int(i) => number(i as f64, line),
        Scalar::Uint(u) => number(u as f64, line),
        Scalar::Float(f) => number(f, line),
        Scalar::Str | Scalar::Timestamp | Scalar::Merge => Ok(Value::from(text)),
    }
}

fn key_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.to_string(),
        Value::Nil => "null".into(),
        Value::Float(f) => kiti_gotmpl::gofmt::format_float(*f, 'g', None),
        other => kiti_gotmpl::gofmt::sprint_value(other),
    }
}

impl<'a> Decoder<'a> {
    fn next(&mut self) -> Option<(Event<'a>, usize)> {
        let e = self.events.get(self.i).cloned();
        self.i += 1;
        e
    }

    fn node(&mut self) -> Result<Value, YamlError> {
        let start = self.nodes;
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(err("document contains excessive aliasing", 0));
        }
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(err("exceeded max depth", 0));
        }
        let outer = std::mem::replace(&mut self.deepest, self.depth);
        let r = self.node_inner(start);
        self.deepest = self.deepest.max(outer);
        self.depth -= 1;
        r
    }

    fn anchor(&mut self, anchor: usize, v: &Value, start: usize) {
        if anchor != 0 {
            let height = self.deepest - self.depth;
            self.anchors
                .insert(anchor, (v.clone(), self.nodes - start, height));
        }
    }

    fn node_inner(&mut self, start: usize) -> Result<Value, YamlError> {
        let Some((ev, line)) = self.next() else {
            return Err(err("unexpected end of stream", 0));
        };
        match ev {
            Event::Scalar(text, style, anchor, tag) => {
                let tag = tag.as_ref().map(|t| (t.handle(), t.suffix()));
                let v = scalar_value(&text, style, tag, line)?;
                self.anchor(anchor, &v, start);
                Ok(v)
            }
            Event::Alias(id) => {
                let (v, size, height) = self
                    .anchors
                    .get(&id)
                    .cloned()
                    .ok_or_else(|| err("unknown anchor referenced", line))?;
                self.nodes += size;
                if self.nodes > MAX_NODES {
                    return Err(err("document contains excessive aliasing", line));
                }
                // Aliases of aliases add up, past what the events nest.
                self.deepest = self.deepest.max(self.depth + height);
                if self.deepest > MAX_DEPTH {
                    return Err(err("exceeded max depth", line));
                }
                Ok(v.deep_copy())
            }
            Event::SequenceStart(_, anchor, _) => {
                let mut items = Vec::new();
                loop {
                    if matches!(self.events.get(self.i), Some((Event::SequenceEnd, _))) {
                        self.i += 1;
                        break;
                    }
                    items.push(self.node()?);
                }
                let v = Value::from(items);
                self.anchor(anchor, &v, start);
                Ok(v)
            }
            Event::MappingStart(_, anchor, _) => {
                let map = Value::new_map();
                let m = map.as_map().expect("map");
                loop {
                    if matches!(self.events.get(self.i), Some((Event::MappingEnd, _))) {
                        self.i += 1;
                        break;
                    }
                    let is_merge = matches!(
                        self.events.get(self.i),
                        Some((Event::Scalar(t, ScalarStyle::Plain, _, None), _)) if t == "<<"
                    );
                    let key = self.node()?;
                    let val = self.node()?;
                    if is_merge {
                        let sources: Vec<Value> = match &val {
                            Value::Map(_) => vec![val.clone()],
                            Value::List(l) => l.iter().rev().cloned().collect(),
                            _ => {
                                return Err(err(
                                    "map merge requires map or sequence of maps as the value",
                                    line,
                                ));
                            }
                        };
                        for s in sources {
                            let Some(sm) = s.as_map() else {
                                return Err(err(
                                    "map merge requires map or sequence of maps as the value",
                                    line,
                                ));
                            };
                            for (k, v) in sm.borrow().iter() {
                                m.borrow_mut().insert(k.clone(), v.clone());
                            }
                        }
                        continue;
                    }
                    m.borrow_mut().insert(key_string(&key), val);
                }
                self.anchor(anchor, &map, start);
                Ok(map)
            }
            other => Err(err(format!("unexpected event {other:?}"), line)),
        }
    }
}

/// Decode every document of `src` (empty documents yield `Nil`).
pub fn from_yaml_documents(src: &str) -> Result<Vec<Value>, YamlError> {
    let mut events = Vec::new();
    // Comments carry no data; capturing them (when another crate enables
    // granit-parser's `comments` feature) also caps how many may stand in a
    // row, which long commented-out values sections exceed.
    let mut options = Options::default();
    options.emit_comments = false;
    for r in Parser::new_from_str_with_options(src, options) {
        let (ev, span) = r.map_err(|e| err(e.info(), e.marker().line()))?;
        // Comment events exist when another crate enables granit-parser's
        // `comments` feature; they carry no data.
        let data = matches!(
            ev,
            Event::StreamStart
                | Event::StreamEnd
                | Event::DocumentStart(..)
                | Event::DocumentEnd
                | Event::Alias(_)
                | Event::Scalar(..)
                | Event::SequenceStart(..)
                | Event::SequenceEnd
                | Event::MappingStart(..)
                | Event::MappingEnd
        );
        if data {
            events.push((ev, span.start.line()));
        }
    }
    let mut d = Decoder {
        events,
        i: 0,
        anchors: HashMap::new(),
        nodes: 0,
        depth: 0,
        deepest: 0,
    };
    let mut docs = Vec::new();
    while let Some((ev, _)) = d.next() {
        match ev {
            Event::DocumentStart(..) => {
                if matches!(d.events.get(d.i), Some((Event::DocumentEnd, _))) {
                    docs.push(Value::Nil);
                } else {
                    docs.push(d.node()?);
                }
            }
            Event::StreamEnd => break,
            _ => {}
        }
    }
    Ok(docs)
}

/// Decode the first document of `src` (`Nil` if empty).
pub fn from_yaml(src: &str) -> Result<Value, YamlError> {
    Ok(from_yaml_documents(src)?
        .into_iter()
        .next()
        .unwrap_or_default())
}

/// Decode a YAML mapping, as Helm reads values files (an empty document is
/// an empty map).
pub fn from_yaml_map(src: &str) -> Result<Value, YamlError> {
    match from_yaml(src)? {
        Value::Nil => Ok(Value::new_map()),
        v @ Value::Map(_) => Ok(v),
        other => Err(err(
            format!(
                "error unmarshaling JSON: while decoding JSON: json: cannot unmarshal {} into Go value of type map[string]interface {{}}",
                json_kind(&other)
            ),
            0,
        )),
    }
}

fn json_kind(v: &Value) -> &'static str {
    match v {
        Value::List(_) => "array",
        Value::String(_) => "string",
        Value::Bool(_) => "bool",
        Value::Float(_) | Value::Int(_) => "number",
        _ => "object",
    }
}

// ---------------------------------------------------------------------------
// Encoding

/// Node tree after the JSON round trip.
enum Node {
    /// A scalar with its text and whether it is a string (vs. a number,
    /// bool or null, which are always plain).
    Scalar(String, bool),
    Seq(Vec<Node>),
    Map(Vec<(String, Node)>),
}

/// go-yaml v2 key order: numbers in strings compare numerically.
fn key_less(a: &str, b: &str) -> bool {
    let ar: Vec<char> = a.chars().collect();
    let br: Vec<char> = b.chars().collect();
    let mut i = 0;
    while i < ar.len() && i < br.len() {
        if ar[i] == br[i] {
            i += 1;
            continue;
        }
        let al = ar[i].is_alphabetic();
        let bl = br[i].is_alphabetic();
        if al && bl {
            return ar[i] < br[i];
        }
        if al || bl {
            return bl;
        }
        let (mut an, mut bn): (i64, i64) = (0, 0);
        if ar[i] == '0' || br[i] == '0' {
            let mut j = i;
            while j > 0 {
                j -= 1;
                if !ar[j].is_ascii_digit() {
                    break;
                }
                if ar[j] != '0' {
                    an = 1;
                    bn = 1;
                    break;
                }
            }
        }
        let mut ai = i;
        while ai < ar.len() && ar[ai].is_ascii_digit() {
            an = an
                .wrapping_mul(10)
                .wrapping_add(i64::from(u32::from(ar[ai]) - u32::from('0')));
            ai += 1;
        }
        let mut bi = i;
        while bi < br.len() && br[bi].is_ascii_digit() {
            bn = bn
                .wrapping_mul(10)
                .wrapping_add(i64::from(u32::from(br[bi]) - u32::from('0')));
            bi += 1;
        }
        if an != bn {
            return an < bn;
        }
        if ai != bi {
            return ai < bi;
        }
        return ar[i] < br[i];
    }
    ar.len() < br.len()
}

fn number_text(json_text: &str) -> String {
    if !json_text.contains(['.', 'e', 'E']) {
        let (i, u) = parse_int_base0(json_text);
        if let Some(i) = i {
            return i.to_string();
        }
        if let Some(u) = u {
            return u.to_string();
        }
    }
    let f: f64 = json_text.parse().unwrap_or(0.0);
    kiti_gotmpl::gofmt::format_float(f, 'g', None)
}

fn to_node(v: &Value) -> Result<Node, String> {
    let Some(_level) = kiti_gotmpl::nesting::enter() else {
        return Err("exceeded max depth".into());
    };
    Ok(match v {
        Value::Nil => Node::Scalar("null".into(), false),
        Value::Bool(b) => Node::Scalar(b.to_string(), false),
        Value::Int(i) => Node::Scalar(i.to_string(), false),
        Value::Float(f) => Node::Scalar(number_text(&json::float(*f).map_err(|e| e.0)?), false),
        Value::String(s) => Node::Scalar(s.to_string(), true),
        Value::List(l) => Node::Seq(l.iter().map(to_node).collect::<Result<_, _>>()?),
        Value::Map(m) => {
            let mut entries: Vec<(String, Node)> = m
                .borrow()
                .iter()
                .map(|(k, v)| Ok((k.clone(), to_node(v)?)))
                .collect::<Result<_, String>>()?;
            entries.sort_by(|(a, _), (b, _)| {
                if key_less(a, b) {
                    std::cmp::Ordering::Less
                } else if key_less(b, a) {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Equal
                }
            });
            Node::Map(entries)
        }
        Value::Object(o) => match o.data() {
            Some(d) => to_node(&d)?,
            None => Node::Map(Vec::new()),
        },
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    Plain,
    Single,
    Double,
    Literal,
}

#[allow(clippy::struct_excessive_bools)]
struct Analysis {
    multiline: bool,
    flow_plain: bool,
    block_plain: bool,
    single: bool,
    block: bool,
}

fn is_yaml_printable(c: char) -> bool {
    let u = u32::from(c);
    c == '\n'
        || (0x20..=0x7E).contains(&u)
        || (0xA0..=0xD7FF).contains(&u)
        || ((0xE000..=0xFFFD).contains(&u) && u != 0xFEFF)
}

fn is_break(c: char) -> bool {
    matches!(c, '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

fn is_blankz(c: Option<char>) -> bool {
    match c {
        None => true,
        Some(c) => c == ' ' || c == '\t' || is_break(c) || c == '\0',
    }
}

fn analyze(s: &str) -> Analysis {
    if s.is_empty() {
        return Analysis {
            multiline: false,
            flow_plain: false,
            block_plain: true,
            single: true,
            block: false,
        };
    }
    let (mut block_ind, mut flow_ind) = (false, false);
    if s.starts_with("---") || s.starts_with("...") {
        block_ind = true;
        flow_ind = true;
    }
    let chars: Vec<char> = s.chars().collect();
    let (mut line_breaks, mut special) = (false, false);
    let (mut leading_space, mut leading_break, mut trailing_space, mut trailing_break) =
        (false, false, false, false);
    let (mut break_space, mut space_break) = (false, false);
    let (mut prev_space, mut prev_break) = (false, false);
    let mut preceded_ws = true;
    for (i, &c) in chars.iter().enumerate() {
        let followed_ws = is_blankz(chars.get(i + 1).copied());
        if i == 0 {
            if matches!(
                c,
                '#' | ','
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '&'
                    | '*'
                    | '!'
                    | '|'
                    | '>'
                    | '\''
                    | '"'
                    | '%'
                    | '@'
                    | '`'
            ) {
                flow_ind = true;
                block_ind = true;
            }
            if c == '?' || c == ':' {
                flow_ind = true;
                if followed_ws {
                    block_ind = true;
                }
            }
            if c == '-' && followed_ws {
                flow_ind = true;
                block_ind = true;
            }
        } else {
            if matches!(c, ',' | '?' | '[' | ']' | '{' | '}') {
                flow_ind = true;
            }
            if c == ':' {
                flow_ind = true;
                if followed_ws {
                    block_ind = true;
                }
            }
            if c == '#' && preceded_ws {
                flow_ind = true;
                block_ind = true;
            }
        }
        if !is_yaml_printable(c) {
            special = true;
        }
        if is_break(c) {
            line_breaks = true;
        }
        if c == ' ' {
            if i == 0 {
                leading_space = true;
            }
            if i == chars.len() - 1 {
                trailing_space = true;
            }
            if prev_break {
                break_space = true;
            }
            prev_space = true;
            prev_break = false;
        } else if is_break(c) {
            if i == 0 {
                leading_break = true;
            }
            if i == chars.len() - 1 {
                trailing_break = true;
            }
            if prev_space {
                space_break = true;
            }
            prev_space = false;
            prev_break = true;
        } else {
            prev_space = false;
            prev_break = false;
        }
        preceded_ws = is_blankz(Some(c));
    }
    let mut a = Analysis {
        multiline: line_breaks,
        flow_plain: true,
        block_plain: true,
        single: true,
        block: true,
    };
    if leading_space || leading_break || trailing_space || trailing_break {
        a.flow_plain = false;
        a.block_plain = false;
    }
    if trailing_space {
        a.block = false;
    }
    if break_space {
        a.flow_plain = false;
        a.block_plain = false;
        a.single = false;
    }
    if space_break || special {
        a.flow_plain = false;
        a.block_plain = false;
        a.single = false;
        a.block = false;
    }
    if line_breaks {
        a.flow_plain = false;
        a.block_plain = false;
    }
    if flow_ind {
        a.flow_plain = false;
    }
    if block_ind {
        a.block_plain = false;
    }
    a
}

const BEST_INDENT: i32 = 2;
const BEST_WIDTH: usize = 80;

#[allow(clippy::struct_excessive_bools)]
struct Emitter {
    out: String,
    column: usize,
    indent: i32,
    indents: Vec<i32>,
    whitespace: bool,
    indention: bool,
    flow_level: usize,
    mapping_context: bool,
    simple_key_context: bool,
    pretty: bool,
}

impl Emitter {
    fn put(&mut self, c: char) {
        self.out.push(c);
        self.column += 1;
    }

    fn put_break(&mut self) {
        self.out.push('\n');
        self.column = 0;
    }

    fn write_break(&mut self, c: char) {
        if c == '\n' {
            self.put_break();
        } else {
            self.out.push(c);
            self.column = 0;
        }
    }

    fn increase_indent(&mut self, flow: bool, indentless: bool) {
        self.indents.push(self.indent);
        if self.indent < 0 {
            self.indent = if flow { BEST_INDENT } else { 0 };
        } else if !indentless {
            self.indent += BEST_INDENT;
        }
    }

    fn pop_indent(&mut self) {
        self.indent = self.indents.pop().unwrap_or(-1);
    }

    fn write_indent(&mut self) {
        let indent = usize::try_from(self.indent.max(0)).unwrap_or(0);
        if !self.indention || self.column > indent || (self.column == indent && !self.whitespace) {
            self.put_break();
        }
        while self.column < indent {
            self.put(' ');
        }
        self.whitespace = true;
        self.indention = true;
    }

    fn write_indicator(&mut self, ind: &str, need_ws: bool, is_ws: bool, is_indention: bool) {
        if need_ws && !self.whitespace {
            self.put(' ');
        }
        for c in ind.chars() {
            self.put(c);
        }
        self.whitespace = is_ws;
        self.indention = self.indention && is_indention;
    }

    fn emit_node(&mut self, n: &Node, mapping: bool, simple_key: bool) {
        self.mapping_context = mapping;
        self.simple_key_context = simple_key;
        match n {
            Node::Scalar(s, is_str) => self.emit_scalar(s, *is_str),
            Node::Seq(items) => {
                if self.flow_level > 0 || items.is_empty() {
                    self.write_indicator("[", true, true, false);
                    self.increase_indent(true, false);
                    self.flow_level += 1;
                    // Only empty collections are emitted in flow style.
                    self.flow_level -= 1;
                    self.pop_indent();
                    self.write_indicator("]", false, false, false);
                    return;
                }
                let indentless = !self.pretty && self.mapping_context && !self.indention;
                self.increase_indent(false, indentless);
                for item in items {
                    self.write_indent();
                    self.write_indicator("-", true, false, true);
                    self.emit_node(item, false, false);
                }
                self.pop_indent();
            }
            Node::Map(entries) => {
                if self.flow_level > 0 || entries.is_empty() {
                    self.write_indicator("{", true, true, false);
                    self.increase_indent(true, false);
                    self.pop_indent();
                    self.write_indicator("}", false, false, false);
                    return;
                }
                self.increase_indent(false, false);
                for (k, v) in entries {
                    self.write_indent();
                    let simple = k.len() <= 128 && !analyze(k).multiline;
                    if simple {
                        self.emit_node(&Node::Scalar(k.clone(), true), true, true);
                        self.write_indicator(":", false, false, false);
                    } else {
                        self.write_indicator("?", true, false, true);
                        self.emit_node(&Node::Scalar(k.clone(), true), true, false);
                        self.write_indent();
                        self.write_indicator(":", true, false, true);
                    }
                    self.emit_node(v, true, false);
                }
                self.pop_indent();
            }
        }
    }

    fn emit_scalar(&mut self, s: &str, is_str: bool) {
        let requested = if !is_str {
            Style::Plain
        } else if s.contains('\n') {
            Style::Literal
        } else if resolve_nonempty(s) == Scalar::Str && !BASE60.is_match(s) {
            Style::Plain
        } else {
            Style::Double
        };
        let a = analyze(s);
        let mut style = requested;
        if self.simple_key_context && a.multiline {
            style = Style::Double;
        }
        if style == Style::Plain {
            if (self.flow_level > 0 && !a.flow_plain) || (self.flow_level == 0 && !a.block_plain) {
                style = Style::Single;
            }
            if s.is_empty() && (self.flow_level > 0 || self.simple_key_context) {
                style = Style::Single;
            }
        }
        if style == Style::Single && !a.single {
            style = Style::Double;
        }
        if style == Style::Literal && (!a.block || self.flow_level > 0 || self.simple_key_context) {
            style = Style::Double;
        }
        self.increase_indent(true, false);
        let allow_breaks = !self.simple_key_context;
        match style {
            Style::Plain => self.write_plain(s, allow_breaks),
            Style::Single => self.write_single(s, allow_breaks),
            Style::Double => self.write_double(s, allow_breaks),
            Style::Literal => self.write_literal(s),
        }
        self.pop_indent();
    }

    fn write_plain(&mut self, s: &str, allow_breaks: bool) {
        if !self.whitespace {
            self.put(' ');
        }
        let chars: Vec<char> = s.chars().collect();
        let (mut spaces, mut breaks) = (false, false);
        for (i, &c) in chars.iter().enumerate() {
            if c == ' ' {
                if allow_breaks
                    && !spaces
                    && self.column > BEST_WIDTH
                    && chars.get(i + 1) != Some(&' ')
                {
                    self.write_indent();
                } else {
                    self.put(c);
                }
                spaces = true;
            } else if is_break(c) {
                if !breaks && c == '\n' {
                    self.put_break();
                }
                self.write_break(c);
                self.indention = true;
                breaks = true;
            } else {
                if breaks {
                    self.write_indent();
                }
                self.put(c);
                self.indention = false;
                spaces = false;
                breaks = false;
            }
        }
        self.whitespace = false;
        self.indention = false;
    }

    fn write_single(&mut self, s: &str, allow_breaks: bool) {
        self.write_indicator("'", true, false, false);
        let chars: Vec<char> = s.chars().collect();
        let n = chars.len();
        let (mut spaces, mut breaks) = (false, false);
        for (i, &c) in chars.iter().enumerate() {
            if c == ' ' {
                if allow_breaks
                    && !spaces
                    && self.column > BEST_WIDTH
                    && i > 0
                    && i < n - 1
                    && chars.get(i + 1) != Some(&' ')
                {
                    self.write_indent();
                } else {
                    self.put(c);
                }
                spaces = true;
            } else if is_break(c) {
                if !breaks && c == '\n' {
                    self.put_break();
                }
                self.write_break(c);
                self.indention = true;
                breaks = true;
            } else {
                if breaks {
                    self.write_indent();
                }
                if c == '\'' {
                    self.put('\'');
                }
                self.put(c);
                self.indention = false;
                spaces = false;
                breaks = false;
            }
        }
        self.write_indicator("'", false, false, false);
        self.whitespace = false;
        self.indention = false;
    }

    #[allow(clippy::many_single_char_names)]
    fn write_double(&mut self, s: &str, allow_breaks: bool) {
        self.write_indicator("\"", true, false, false);
        let chars: Vec<char> = s.chars().collect();
        let n = chars.len();
        let mut spaces = false;
        // go-yaml's `is_bom` looks at the start of the value, not at `i`:
        // a leading BOM escapes every character.
        let bom = s.starts_with('\u{FEFF}');
        for (i, &c) in chars.iter().enumerate() {
            if !is_yaml_printable(c) || bom || is_break(c) || c == '"' || c == '\\' {
                self.put('\\');
                let v = u32::from(c);
                match v {
                    0x00 => self.put('0'),
                    0x07 => self.put('a'),
                    0x08 => self.put('b'),
                    0x09 => self.put('t'),
                    0x0A => self.put('n'),
                    0x0B => self.put('v'),
                    0x0C => self.put('f'),
                    0x0D => self.put('r'),
                    0x1B => self.put('e'),
                    0x22 => self.put('"'),
                    0x5C => self.put('\\'),
                    0x85 => self.put('N'),
                    0xA0 => self.put('_'),
                    0x2028 => self.put('L'),
                    0x2029 => self.put('P'),
                    _ => {
                        let (p, w) = if v <= 0xFF {
                            ('x', 2)
                        } else if v <= 0xFFFF {
                            ('u', 4)
                        } else {
                            ('U', 8)
                        };
                        self.put(p);
                        let mut h = String::new();
                        let _ = write!(h, "{v:0w$X}");
                        for d in h.chars() {
                            self.put(d);
                        }
                    }
                }
                spaces = false;
            } else if c == ' ' {
                if allow_breaks && !spaces && self.column > BEST_WIDTH && i > 0 && i < n - 1 {
                    self.write_indent();
                    if chars.get(i + 1) == Some(&' ') {
                        self.put('\\');
                    }
                } else {
                    self.put(c);
                }
                spaces = true;
            } else {
                self.put(c);
                spaces = false;
            }
        }
        self.write_indicator("\"", false, false, false);
        self.whitespace = false;
        self.indention = false;
    }

    fn write_literal(&mut self, s: &str) {
        self.write_indicator("|", true, false, false);
        let chars: Vec<char> = s.chars().collect();
        if chars.first().is_some_and(|&c| c == ' ' || is_break(c)) {
            self.write_indicator(&BEST_INDENT.to_string(), false, false, false);
        }
        let chomp = match chars.len() {
            0 => Some('-'),
            n => {
                if !is_break(chars[n - 1]) {
                    Some('-')
                } else if n == 1 || is_break(chars[n - 2]) {
                    Some('+')
                } else {
                    None
                }
            }
        };
        if let Some(c) = chomp {
            self.write_indicator(&c.to_string(), false, false, false);
        }
        self.put_break();
        self.indention = true;
        self.whitespace = true;
        let mut breaks = true;
        for &c in &chars {
            if is_break(c) {
                self.write_break(c);
                self.indention = true;
                breaks = true;
            } else {
                if breaks {
                    self.write_indent();
                    breaks = false;
                }
                self.put(c);
                self.indention = false;
            }
        }
    }
}

fn resolve_nonempty(s: &str) -> Scalar {
    resolve(s)
}

/// Encode like Helm's `toYaml` (`sigs.k8s.io/yaml.Marshal`), including the
/// trailing newline (Helm trims it).
pub fn to_yaml(v: &Value) -> Result<String, String> {
    encode(v, false)
}

/// Like [`to_yaml`] but with indented sequences (`toYamlPretty`).
pub fn to_yaml_pretty(v: &Value) -> Result<String, String> {
    encode(v, true)
}

fn encode(v: &Value, pretty: bool) -> Result<String, String> {
    let node = to_node(v)?;
    let mut e = Emitter {
        out: String::new(),
        column: 0,
        indent: -1,
        indents: Vec::new(),
        whitespace: true,
        indention: true,
        flow_level: 0,
        mapping_context: false,
        simple_key_context: false,
        pretty,
    };
    e.emit_node(&node, false, false);
    // Document end.
    e.write_indent();
    Ok(e.out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn y(src: &str) -> String {
        to_yaml(&from_yaml(src).unwrap()).unwrap()
    }

    #[test]
    fn long_comment_runs_parse() {
        // A commented-out block inside a sequence, longer than the
        // parser's comment buffer.
        let src = format!("a:\n  - 1\n{}  - 2\nb: 3\n", "  # x\n".repeat(500));
        let v = from_yaml_documents(&src).unwrap();
        assert_eq!(to_yaml(&v[0]).unwrap(), "a:\n- 1\n- 2\nb: 3\n");
    }

    #[test]
    fn values_semantics() {
        let v =
            from_yaml("a: yes\nb: 0777\nc: 1_000\nd: '1'\ne: ~\nf: 2001-01-01\ng: 1.5\n").unwrap();
        assert_eq!(
            kiti_gotmpl::gofmt::sprint_value(&v),
            "map[a:true b:511 c:1000 d:1 e:<nil> f:2001-01-01 g:1.5]"
        );
        let v = from_yaml("base: &b {x: 1, z: 2}\nm:\n  <<: *b\n  z: 3\ny: 1\n").unwrap();
        assert_eq!(
            kiti_gotmpl::gofmt::sprint_value(&v),
            "map[base:map[x:1 z:2] m:map[x:1 z:3] true:1]"
        );
    }

    #[test]
    fn hostile_documents() {
        let mut bomb = String::from("a: &a [x, x, x, x, x, x, x, x, x, x]\n");
        for i in 0..9 {
            let (p, n) = (char::from(b'a' + i), char::from(b'b' + i));
            let _ = writeln!(
                bomb,
                "{n}: &{n} [*{p}, *{p}, *{p}, *{p}, *{p}, *{p}, *{p}, *{p}, *{p}, *{p}]"
            );
        }
        assert!(
            from_yaml(&bomb)
                .unwrap_err()
                .to_string()
                .contains("excessive aliasing")
        );
        let deep = format!("{}{}", "[".repeat(5000), "]".repeat(5000));
        assert!(from_yaml(&deep).is_err());
    }

    #[test]
    fn emits_like_go_yaml() {
        assert_eq!(
            y("b: 1\na: [x, {}]\nc: {}\nd: []\n"),
            "a:\n- x\n- {}\nb: 1\nc: {}\nd: []\n"
        );
        assert_eq!(
            y("s: 'yes'\nt: ''\nu: '123'\nv: ': x'\nw: '#c'\n"),
            "s: \"yes\"\nt: \"\"\nu: \"123\"\nv: ': x'\nw: '#c'\n"
        );
        assert_eq!(
            y("l: \"a\\nb\\n\"\nm: \"a\\n\"\no: \"a\"\n"),
            "l: |\n  a\n  b\nm: |\n  a\no: a\n"
        );
        assert_eq!(y("a10: 1\na9: 2\n"), "a9: 2\na10: 1\n");
        assert_eq!(y("big: 1000000\nf: 1.0e-7\n"), "big: 1000000\nf: 1e-07\n");
        assert_eq!(y("- a: 1\n  b: [1, 2]\n"), "- a: 1\n  b:\n  - 1\n  - 2\n");
    }
}

// SPDX-License-Identifier: Apache-2.0
//! Parser for Go `text/template`, following Go's `parse/parse.go`.

use std::fmt;
use std::sync::Arc;

use crate::lex::{Item, Kind, lex};

/// A parsed template body.
#[derive(Debug)]
pub(crate) struct Tree {
    pub name: String,
    /// Name of the source the tree was parsed from (for error locations).
    pub parse_name: String,
    pub root: Vec<Node>,
    pub src: Arc<str>,
}

#[derive(Debug)]
pub(crate) enum Node {
    Text(String),
    Action(Pipe),
    If(Control),
    With(Control),
    Range(Control),
    Template {
        pos: usize,
        name: String,
        pipe: Option<Pipe>,
    },
    Break,
    Continue,
}

#[derive(Debug)]
pub(crate) struct Control {
    pub pipe: Pipe,
    pub list: Vec<Node>,
    pub else_list: Option<Vec<Node>>,
}

#[derive(Debug)]
pub(crate) struct Pipe {
    pub pos: usize,
    pub is_assign: bool,
    pub decl: Vec<String>,
    pub cmds: Vec<Command>,
}

#[derive(Debug)]
pub(crate) struct Command {
    pub pos: usize,
    pub args: Vec<Arg>,
}

#[derive(Debug)]
pub(crate) enum Arg {
    Field {
        pos: usize,
        idents: Vec<String>,
    },
    Variable {
        pos: usize,
        idents: Vec<String>,
    },
    Chain {
        pos: usize,
        node: Box<Arg>,
        fields: Vec<String>,
    },
    Identifier {
        pos: usize,
        name: String,
    },
    Dot(usize),
    Nil(usize),
    Bool(usize, bool),
    Number(usize, Number),
    String {
        pos: usize,
        quoted: String,
        text: String,
    },
    Pipe(Box<Pipe>),
}

impl Arg {
    pub(crate) fn pos(&self) -> usize {
        match self {
            Self::Field { pos, .. }
            | Self::Variable { pos, .. }
            | Self::Chain { pos, .. }
            | Self::Identifier { pos, .. }
            | Self::Dot(pos)
            | Self::Nil(pos)
            | Self::Bool(pos, _)
            | Self::Number(pos, _)
            | Self::String { pos, .. } => *pos,
            Self::Pipe(p) => p.pos,
        }
    }
}

/// A numeric literal with all its valid interpretations.
#[derive(Debug, Clone)]
pub(crate) struct Number {
    pub text: String,
    pub int: Option<i64>,
    pub float: Option<f64>,
    pub is_char: bool,
}

impl Number {
    fn parse(text: &str, is_char: bool) -> Result<Number, String> {
        if is_char {
            let c = unquote_char(text)
                .ok_or_else(|| format!("malformed character constant: {text}"))?;
            let i = i64::from(u32::from(c));
            return Ok(Number {
                text: text.into(),
                int: Some(i),
                float: Some(f64::from(u32::from(c))),
                is_char: true,
            });
        }
        if text.ends_with('i') {
            return Err(format!("complex numbers are not supported: {text:?}"));
        }
        let mut n = Number {
            text: text.into(),
            int: None,
            float: None,
            is_char: false,
        };
        if let Some(i) = parse_go_int(text) {
            n.int = Some(i);
            #[allow(clippy::cast_precision_loss)] // Go's untyped constant conversion
            {
                n.float = Some(i as f64);
            }
            return Ok(n);
        }
        let looks_float = text.contains(['.', 'e', 'E', 'p', 'P']);
        let is_hex = text
            .trim_start_matches(['+', '-'])
            .to_ascii_lowercase()
            .starts_with("0x");
        if !is_hex && let Ok(f) = text.replace('_', "").parse::<f64>() {
            if !looks_float {
                return Err(format!("integer overflow: {text:?}"));
            }
            n.float = Some(f);
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_precision_loss,
                clippy::float_cmp
            )]
            if f.fract() == 0.0 && f.abs() < 9.2e18 && (f as i64) as f64 == f {
                n.int = Some(f as i64);
            }
            return Ok(n);
        }
        if parse_go_uint(text).is_some() {
            return Err(format!("integer overflow: {text:?}"));
        }
        Err(format!("illegal number syntax: {text:?}"))
    }

    /// Whether the literal is treated as a float constant.
    pub(crate) fn is_float_literal(&self) -> bool {
        let lower = self.text.to_ascii_lowercase();
        let hex = lower.trim_start_matches(['+', '-']).starts_with("0x");
        !self.is_char
            && !hex
            && self.text.contains(['.', 'e', 'E', 'p', 'P'])
            && self.float.is_some()
    }
}

fn split_base(text: &str) -> (bool, u32, String) {
    let (neg, rest) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let lower = rest.to_ascii_lowercase();
    let (base, digits) = if let Some(d) = lower.strip_prefix("0x") {
        (16, d.to_string())
    } else if let Some(d) = lower.strip_prefix("0o") {
        (8, d.to_string())
    } else if let Some(d) = lower.strip_prefix("0b") {
        (2, d.to_string())
    } else if lower.len() > 1 && lower.starts_with('0') {
        (8, lower[1..].to_string())
    } else {
        (10, lower)
    };
    (neg, base, digits.replace('_', ""))
}

/// Go `strconv.ParseInt(text, 0, 64)`.
pub(crate) fn parse_go_int(text: &str) -> Option<i64> {
    let (neg, base, digits) = split_base(text);
    if digits.is_empty() || digits.starts_with(['+', '-']) {
        return None;
    }
    let u = u64::from_str_radix(&digits, base).ok()?;
    if neg {
        if u > i64::MAX as u64 + 1 {
            return None;
        }
        Some(u.cast_signed().wrapping_neg())
    } else {
        i64::try_from(u).ok()
    }
}

fn parse_go_uint(text: &str) -> Option<u64> {
    let (neg, base, digits) = split_base(text);
    if neg || digits.is_empty() || digits.starts_with(['+', '-']) {
        return None;
    }
    u64::from_str_radix(&digits, base).ok()
}

/// Go `strconv.Unquote` for interpreted (`"..."`) and raw (`` `...` ``)
/// strings.
pub(crate) fn unquote(s: &str) -> Option<String> {
    if let Some(raw) = s.strip_prefix('`').and_then(|r| r.strip_suffix('`')) {
        return Some(raw.replace('\r', ""));
    }
    let inner = s.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut it = inner.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            if c == '"' || c == '\n' {
                return None;
            }
            out.push(c);
            continue;
        }
        unescape(&mut it, &mut out, '"')?;
    }
    Some(out)
}

fn unquote_char(s: &str) -> Option<char> {
    let inner = s.strip_prefix('\'')?.strip_suffix('\'')?;
    let mut it = inner.chars().peekable();
    let mut out = String::new();
    let c = it.next()?;
    if c == '\\' {
        unescape(&mut it, &mut out, '\'')?;
    } else {
        out.push(c);
    }
    if it.next().is_some() {
        return None;
    }
    let mut chars = out.chars();
    let r = chars.next()?;
    chars.next().is_none().then_some(r)
}

fn unescape(
    it: &mut std::iter::Peekable<std::str::Chars<'_>>,
    out: &mut String,
    q: char,
) -> Option<()> {
    let e = it.next()?;
    match e {
        'a' => out.push('\x07'),
        'b' => out.push('\x08'),
        'f' => out.push('\x0c'),
        'n' => out.push('\n'),
        'r' => out.push('\r'),
        't' => out.push('\t'),
        'v' => out.push('\x0b'),
        '\\' => out.push('\\'),
        c if c == q => out.push(c),
        'x' | 'u' | 'U' => {
            let n = match e {
                'x' => 2,
                'u' => 4,
                _ => 8,
            };
            let mut v = 0u32;
            for _ in 0..n {
                v = v * 16 + it.next()?.to_digit(16)?;
            }
            if e == 'x' {
                // A byte value; only valid as ASCII in a UTF-8 string model.
                out.push(char::from_u32(v)?);
            } else {
                out.push(char::from_u32(v)?);
            }
        }
        '0'..='7' => {
            let mut v = e.to_digit(8)?;
            for _ in 0..2 {
                v = v * 8 + it.next()?.to_digit(8)?;
            }
            if v > 255 {
                return None;
            }
            out.push(char::from_u32(v)?);
        }
        _ => return None,
    }
    Some(())
}

/// A parse failure with its byte offset.
#[derive(Debug)]
pub(crate) struct ParseFailure {
    pub pos: usize,
    pub msg: String,
}

type PResult<T> = Result<T, ParseFailure>;

struct Parser<'a> {
    items: Vec<Item>,
    i: usize,
    vars: Vec<String>,
    range_depth: usize,
    has_func: &'a dyn Fn(&str) -> bool,
    trees: Vec<(String, Vec<Node>)>,
    last_pos: usize,
    /// Nesting of pipelines and control structures.
    depth: usize,
}

/// Deepest nesting of parentheses and control structures accepted.
const MAX_DEPTH: usize = 200;

/// Parse `src`: the main tree (named `name`) plus every `define`/`block`,
/// in definition order. Duplicate non-empty definitions are an error.
pub(crate) fn parse(
    name: &str,
    src: &str,
    has_func: &dyn Fn(&str) -> bool,
) -> PResult<Vec<(String, Vec<Node>)>> {
    let mut p = Parser {
        items: lex(src),
        i: 0,
        vars: vec!["$".into()],
        range_depth: 0,
        has_func,
        trees: Vec::new(),
        last_pos: 0,
        depth: 0,
    };
    let root = p.parse_root()?;
    p.add_tree(name.to_string(), root)?;
    Ok(p.trees)
}

/// Whether a list holds only whitespace text (Go `parse.IsEmptyTree`).
pub(crate) fn is_empty_tree(list: &[Node]) -> bool {
    list.iter().all(|n| match n {
        Node::Text(t) => t.trim().is_empty(),
        _ => false,
    })
}

impl Parser<'_> {
    fn err<T>(&self, msg: impl Into<String>) -> PResult<T> {
        Err(ParseFailure {
            pos: self.last_pos,
            msg: msg.into(),
        })
    }

    fn next(&mut self) -> Item {
        let it = self.items[self.i.min(self.items.len() - 1)].clone();
        if self.i < self.items.len() {
            self.i += 1;
        }
        self.last_pos = it.pos;
        it
    }

    fn backup(&mut self) {
        self.i -= 1;
    }

    fn peek(&self) -> &Item {
        &self.items[self.i.min(self.items.len() - 1)]
    }

    fn next_non_space(&mut self) -> Item {
        loop {
            let it = self.next();
            if it.kind != Kind::Space {
                return it;
            }
        }
    }

    fn peek_non_space(&mut self) -> Item {
        let it = self.next_non_space();
        self.backup();
        it
    }

    fn expect(&mut self, kind: Kind, context: &str) -> PResult<Item> {
        let it = self.next_non_space();
        if it.kind != kind {
            return self.unexpected(&it, context);
        }
        Ok(it)
    }

    fn unexpected<T>(&self, it: &Item, context: &str) -> PResult<T> {
        if it.kind == Kind::Error {
            return self.err(it.val.clone());
        }
        self.err(format!("unexpected {} in {context}", item_str(it)))
    }

    fn add_tree(&mut self, name: String, root: Vec<Node>) -> PResult<()> {
        if let Some(idx) = self.trees.iter().position(|(n, _)| *n == name) {
            if is_empty_tree(&self.trees[idx].1) {
                self.trees[idx].1 = root;
                return Ok(());
            }
            if !is_empty_tree(&root) {
                return self.err(format!(
                    "template: multiple definition of template {name:?}"
                ));
            }
            return Ok(());
        }
        self.trees.push((name, root));
        Ok(())
    }

    fn parse_root(&mut self) -> PResult<Vec<Node>> {
        let mut root = Vec::new();
        while self.peek().kind != Kind::Eof {
            if self.peek().kind == Kind::LeftDelim {
                let save = self.i;
                self.next();
                if self.next_non_space().kind == Kind::Define {
                    self.parse_definition()?;
                    continue;
                }
                self.i = save;
            }
            match self.text_or_action()? {
                Parsed::Node(n) => root.push(n),
                Parsed::End => return self.err("unexpected {{end}}"),
                Parsed::Else(_) => return self.err("unexpected {{else}}"),
            }
        }
        Ok(root)
    }

    fn parse_definition(&mut self) -> PResult<()> {
        let context = "define clause";
        let it = self.next_non_space();
        if !matches!(it.kind, Kind::String | Kind::RawString) {
            return self.unexpected(&it, context);
        }
        let Some(name) = unquote(&it.val) else {
            return self.err(format!("invalid syntax: {}", it.val));
        };
        self.expect(Kind::RightDelim, context)?;
        let saved_vars = std::mem::replace(&mut self.vars, vec!["$".into()]);
        let (list, end) = self.item_list()?;
        self.vars = saved_vars;
        if !matches!(end, Parsed::End) {
            return self.err(format!("unexpected {} in {context}", parsed_str(&end)));
        }
        self.add_tree(name, list)
    }

    fn item_list(&mut self) -> PResult<(Vec<Node>, Parsed)> {
        let mut list = Vec::new();
        while self.peek_non_space().kind != Kind::Eof {
            match self.text_or_action()? {
                Parsed::Node(n) => list.push(n),
                other => return Ok((list, other)),
            }
        }
        self.err("unexpected EOF")
    }

    fn text_or_action(&mut self) -> PResult<Parsed> {
        let it = self.next_non_space();
        match it.kind {
            Kind::Text => Ok(Parsed::Node(Node::Text(it.val))),
            Kind::LeftDelim => self.action(),
            _ => self.unexpected(&it, "input"),
        }
    }

    fn action(&mut self) -> PResult<Parsed> {
        let tok = self.next_non_space();
        match tok.kind {
            Kind::Block => {
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return self.err("max expression depth exceeded");
                }
                let r = self.block_control();
                self.depth -= 1;
                return r;
            }
            Kind::Break | Kind::Continue => {
                let t = self.next_non_space();
                let word = if tok.kind == Kind::Break {
                    "break"
                } else {
                    "continue"
                };
                if t.kind != Kind::RightDelim {
                    return self.unexpected(&t, &format!("{{{{{word}}}}}"));
                }
                if self.range_depth == 0 {
                    return self.err(format!("{{{{{word}}}}} outside {{{{range}}}}"));
                }
                return Ok(Parsed::Node(if tok.kind == Kind::Break {
                    Node::Break
                } else {
                    Node::Continue
                }));
            }
            Kind::Else => return self.else_control(tok.pos),
            Kind::End => {
                self.expect(Kind::RightDelim, "end")?;
                return Ok(Parsed::End);
            }
            Kind::If => return self.control(Kind::If).map(Parsed::Node),
            Kind::Range => return self.control(Kind::Range).map(Parsed::Node),
            Kind::With => return self.control(Kind::With).map(Parsed::Node),
            Kind::Template => return self.template_control(),
            _ => {}
        }
        self.backup();
        let pipe = self.pipeline("command", Kind::RightDelim)?;
        Ok(Parsed::Node(Node::Action(pipe)))
    }

    fn else_control(&mut self, pos: usize) -> PResult<Parsed> {
        let peek = self.peek_non_space();
        if matches!(peek.kind, Kind::If | Kind::With) {
            return Ok(Parsed::Else(pos));
        }
        self.expect(Kind::RightDelim, "else")?;
        Ok(Parsed::Else(pos))
    }

    fn control(&mut self, kind: Kind) -> PResult<Node> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.err("max expression depth exceeded");
        }
        let r = self.control_inner(kind);
        self.depth -= 1;
        r
    }

    fn control_inner(&mut self, kind: Kind) -> PResult<Node> {
        let context = match kind {
            Kind::If => "if",
            Kind::Range => "range",
            _ => "with",
        };
        let mark = self.vars.len();
        let pipe = self.pipeline(context, Kind::RightDelim)?;
        if kind == Kind::Range {
            self.range_depth += 1;
        }
        let (list, next) = self.item_list()?;
        if kind == Kind::Range {
            self.range_depth -= 1;
        }
        let mut else_list = None;
        match next {
            Parsed::End => {}
            Parsed::Else(_) => {
                if kind == Kind::If && self.peek().kind == Kind::If {
                    self.next();
                    else_list = Some(vec![self.control(Kind::If)?]);
                } else if kind == Kind::With && self.peek().kind == Kind::With {
                    self.next();
                    else_list = Some(vec![self.control(Kind::With)?]);
                } else {
                    let (l, n) = self.item_list()?;
                    if !matches!(n, Parsed::End) {
                        return self.err(format!("expected end; found {}", parsed_str(&n)));
                    }
                    else_list = Some(l);
                }
            }
            Parsed::Node(_) => unreachable!("item_list returns only End/Else"),
        }
        self.vars.truncate(mark);
        let c = Control {
            pipe,
            list,
            else_list,
        };
        Ok(match kind {
            Kind::If => Node::If(c),
            Kind::Range => Node::Range(c),
            _ => Node::With(c),
        })
    }

    fn template_name(&mut self, context: &str) -> PResult<(usize, String)> {
        let it = self.next_non_space();
        if !matches!(it.kind, Kind::String | Kind::RawString) {
            return self.unexpected(&it, context);
        }
        match unquote(&it.val) {
            Some(s) => Ok((it.pos, s)),
            None => self.err(format!("invalid syntax: {}", it.val)),
        }
    }

    fn template_control(&mut self) -> PResult<Parsed> {
        let context = "template clause";
        let (pos, name) = self.template_name(context)?;
        let pipe = if self.next_non_space().kind == Kind::RightDelim {
            None
        } else {
            self.backup();
            Some(self.pipeline(context, Kind::RightDelim)?)
        };
        Ok(Parsed::Node(Node::Template { pos, name, pipe }))
    }

    fn block_control(&mut self) -> PResult<Parsed> {
        let context = "block clause";
        let (pos, name) = self.template_name(context)?;
        let pipe = self.pipeline(context, Kind::RightDelim)?;
        let saved_vars = std::mem::replace(&mut self.vars, vec!["$".into()]);
        let (list, end) = self.item_list()?;
        self.vars = saved_vars;
        if !matches!(end, Parsed::End) {
            return self.err(format!("unexpected {} in {context}", parsed_str(&end)));
        }
        self.add_tree(name.clone(), list)?;
        Ok(Parsed::Node(Node::Template {
            pos,
            name,
            pipe: Some(pipe),
        }))
    }

    fn pipeline(&mut self, context: &str, end: Kind) -> PResult<Pipe> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.err("max expression depth exceeded");
        }
        let r = self.pipeline_inner(context, end);
        self.depth -= 1;
        r
    }

    fn pipeline_inner(&mut self, context: &str, end: Kind) -> PResult<Pipe> {
        let pos = self.peek_non_space().pos;
        let mut pipe = Pipe {
            pos,
            is_assign: false,
            decl: Vec::new(),
            cmds: Vec::new(),
        };
        loop {
            let v = self.peek_non_space();
            if v.kind != Kind::Variable {
                break;
            }
            let save = self.i;
            self.next_non_space();
            let after = self.peek().clone();
            let nxt = self.peek_non_space();
            match nxt.kind {
                Kind::Assign | Kind::Declare => {
                    pipe.is_assign = nxt.kind == Kind::Assign;
                    self.next_non_space();
                    pipe.decl.push(v.val.clone());
                    self.vars.push(v.val);
                    break;
                }
                Kind::Char if nxt.val == "," => {
                    self.next_non_space();
                    pipe.decl.push(v.val.clone());
                    self.vars.push(v.val);
                    if context == "range" && pipe.decl.len() < 2 {
                        match self.peek_non_space().kind {
                            Kind::Variable | Kind::RightDelim | Kind::RightParen => continue,
                            _ => return self.err("range can only initialize variables"),
                        }
                    }
                    return self.err(format!("too many declarations in {context}"));
                }
                _ => {
                    let _ = after;
                    self.i = save;
                    break;
                }
            }
        }
        loop {
            let tok = self.next_non_space();
            if tok.kind == end {
                if pipe.cmds.is_empty() {
                    return self.err(format!("missing value for {context}"));
                }
                for (i, c) in pipe.cmds.iter().enumerate().skip(1) {
                    if matches!(
                        c.args[0],
                        Arg::Bool(..)
                            | Arg::Dot(_)
                            | Arg::Nil(_)
                            | Arg::Number(..)
                            | Arg::String { .. }
                    ) {
                        return self.err(format!(
                            "non executable command in pipeline stage {}",
                            i + 1
                        ));
                    }
                }
                return Ok(pipe);
            }
            match tok.kind {
                Kind::Bool
                | Kind::CharConstant
                | Kind::Dot
                | Kind::Field
                | Kind::Identifier
                | Kind::Number
                | Kind::Nil
                | Kind::RawString
                | Kind::String
                | Kind::Variable
                | Kind::LeftParen => {
                    self.backup();
                    let cmd = self.command()?;
                    pipe.cmds.push(cmd);
                }
                _ => return self.unexpected(&tok, context),
            }
        }
    }

    fn command(&mut self) -> PResult<Command> {
        let pos = self.peek_non_space().pos;
        let mut cmd = Command {
            pos,
            args: Vec::new(),
        };
        loop {
            self.peek_non_space();
            if let Some(op) = self.operand()? {
                cmd.args.push(op);
            }
            let tok = self.next();
            match tok.kind {
                Kind::Space => continue,
                Kind::RightDelim | Kind::RightParen => self.backup(),
                Kind::Pipe => {}
                _ => return self.unexpected(&tok, "operand"),
            }
            break;
        }
        if cmd.args.is_empty() {
            return self.err("empty command");
        }
        Ok(cmd)
    }

    fn operand(&mut self) -> PResult<Option<Arg>> {
        let Some(node) = self.term()? else {
            return Ok(None);
        };
        if self.peek().kind != Kind::Field {
            return Ok(Some(node));
        }
        let pos = self.peek().pos;
        let mut fields = Vec::new();
        while self.peek().kind == Kind::Field {
            let f = self.next();
            fields.push(f.val[1..].to_string());
        }
        Ok(Some(match node {
            // Go re-creates the node at the chain's position (the second
            // field), which is what errors report.
            Arg::Field { mut idents, .. } => {
                idents.extend(fields);
                Arg::Field { pos, idents }
            }
            Arg::Variable { mut idents, .. } => {
                idents.extend(fields);
                Arg::Variable { pos, idents }
            }
            Arg::Bool(..) | Arg::String { .. } | Arg::Number(..) | Arg::Nil(_) | Arg::Dot(_) => {
                return self.err(format!("unexpected . after term {:?}", node.to_string()));
            }
            other => Arg::Chain {
                pos,
                node: Box::new(other),
                fields,
            },
        }))
    }

    fn term(&mut self) -> PResult<Option<Arg>> {
        let tok = self.next_non_space();
        Ok(Some(match tok.kind {
            Kind::Identifier => {
                if !(self.has_func)(&tok.val) {
                    return self.err(format!("function {:?} not defined", tok.val));
                }
                Arg::Identifier {
                    pos: tok.pos,
                    name: tok.val,
                }
            }
            Kind::Dot => Arg::Dot(tok.pos),
            Kind::Nil => Arg::Nil(tok.pos),
            Kind::Variable => {
                let mut parts = tok.val.split('.');
                let head = parts.next().unwrap_or("$").to_string();
                if !self.vars.contains(&head) {
                    return self.err(format!("undefined variable {head:?}"));
                }
                let mut idents = vec![head];
                idents.extend(parts.map(str::to_string));
                Arg::Variable {
                    pos: tok.pos,
                    idents,
                }
            }
            Kind::Field => Arg::Field {
                pos: tok.pos,
                idents: tok.val[1..].split('.').map(str::to_string).collect(),
            },
            Kind::Bool => Arg::Bool(tok.pos, tok.val == "true"),
            Kind::CharConstant | Kind::Number => {
                match Number::parse(&tok.val, tok.kind == Kind::CharConstant) {
                    Ok(n) => Arg::Number(tok.pos, n),
                    Err(e) => return self.err(e),
                }
            }
            Kind::LeftParen => Arg::Pipe(Box::new(
                self.pipeline("parenthesized pipeline", Kind::RightParen)?,
            )),
            Kind::String | Kind::RawString => match unquote(&tok.val) {
                Some(text) => Arg::String {
                    pos: tok.pos,
                    quoted: tok.val,
                    text,
                },
                None => return self.err(format!("invalid syntax: {}", tok.val)),
            },
            _ => {
                self.backup();
                return Ok(None);
            }
        }))
    }
}

enum Parsed {
    Node(Node),
    End,
    Else(#[allow(dead_code)] usize),
}

fn parsed_str(p: &Parsed) -> &'static str {
    match p {
        Parsed::End => "{{end}}",
        Parsed::Else(_) => "{{else}}",
        Parsed::Node(_) => "node",
    }
}

fn item_str(it: &Item) -> String {
    match it.kind {
        Kind::Eof => "EOF".into(),
        Kind::Error => it.val.clone(),
        Kind::Block
        | Kind::Break
        | Kind::Continue
        | Kind::Dot
        | Kind::Define
        | Kind::Else
        | Kind::End
        | Kind::If
        | Kind::Nil
        | Kind::Range
        | Kind::Template
        | Kind::With => format!("<{}>", it.val),
        _ if it.val.chars().count() > 10 => {
            let short: String = it.val.chars().take(10).collect();
            format!("{short:?}...")
        }
        _ => format!("{:?}", it.val),
    }
}

impl fmt::Display for Arg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Field { idents, .. } => {
                for i in idents {
                    write!(f, ".{i}")?;
                }
                Ok(())
            }
            Self::Variable { idents, .. } => f.write_str(&idents.join(".")),
            Self::Chain { node, fields, .. } => {
                if matches!(**node, Arg::Pipe(_)) {
                    write!(f, "({node})")?;
                } else {
                    write!(f, "{node}")?;
                }
                for x in fields {
                    write!(f, ".{x}")?;
                }
                Ok(())
            }
            Self::Identifier { name, .. } => f.write_str(name),
            Self::Dot(_) => f.write_str("."),
            Self::Nil(_) => f.write_str("nil"),
            Self::Bool(_, b) => write!(f, "{b}"),
            Self::Number(_, n) => f.write_str(&n.text),
            Self::String { quoted, .. } => f.write_str(quoted),
            Self::Pipe(p) => write!(f, "{p}"),
        }
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, a) in self.args.iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            if matches!(a, Arg::Pipe(_)) {
                write!(f, "({a})")?;
            } else {
                write!(f, "{a}")?;
            }
        }
        Ok(())
    }
}

impl fmt::Display for Pipe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.decl.is_empty() {
            f.write_str(&self.decl.join(", "))?;
            f.write_str(if self.is_assign { " = " } else { " := " })?;
        }
        for (i, c) in self.cmds.iter().enumerate() {
            if i > 0 {
                f.write_str(" | ")?;
            }
            write!(f, "{c}")?;
        }
        Ok(())
    }
}

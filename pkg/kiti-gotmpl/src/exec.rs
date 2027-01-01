// SPDX-License-Identifier: Apache-2.0
//! Template execution, following Go's `text/template/exec.go`.

use std::collections::HashMap;
use std::sync::Arc;

use miette::NamedSource;

use crate::error::{Error, ExecError, FuncError, line_col};
use crate::gofmt::sprint_value;
use crate::nesting;
use crate::parse::{Arg, Command, Control, Node, Pipe, Tree};
use crate::value::Value;
use crate::{Ctx, MissingKey, Templates};

/// A chain of template namespaces (inline `tpl` sources shadow the set).
pub(crate) struct Scope<'a> {
    pub trees: &'a HashMap<String, Arc<Tree>>,
    pub parent: Option<&'a Scope<'a>>,
}

impl Scope<'_> {
    pub(crate) fn lookup(&self, name: &str) -> Option<&Arc<Tree>> {
        self.trees
            .get(name)
            .or_else(|| self.parent.and_then(|p| p.lookup(name)))
    }
}

pub(crate) struct Env<'a> {
    pub set: &'a Templates,
    pub scope: &'a Scope<'a>,
}

/// An evaluated value; `None` is Go's invalid `reflect.Value`
/// (prints `<no value>`).
type Val = Option<Value>;

enum Flow {
    Normal,
    Break,
    Continue,
}

type R<T> = Result<T, Error>;

pub(crate) fn execute(
    env: &Env<'_>,
    name: &str,
    data: &Value,
    out: &mut String,
    depth: usize,
) -> R<()> {
    let Some(tree) = env.scope.lookup(name) else {
        return Err(Error::NoTemplate {
            name: name.to_string(),
            parent: env.set.name.clone(),
        });
    };
    let dot = if data.is_nil() {
        None
    } else {
        Some(data.clone())
    };
    let mut st = State {
        env,
        tree,
        vars: vec![("$".into(), dot.clone())],
        out,
        depth,
    };
    if depth > env.set.max_depth {
        return Err(st.error(
            0,
            String::new(),
            format!("exceeded maximum template depth ({})", env.set.max_depth),
        ));
    }
    st.walk_list(&dot, &tree.root)?;
    Ok(())
}

struct State<'a, 'o> {
    env: &'a Env<'a>,
    tree: &'a Tree,
    vars: Vec<(String, Val)>,
    out: &'o mut String,
    depth: usize,
}

fn is_true(v: &Val) -> bool {
    v.as_ref().is_some_and(Value::is_true)
}

fn to_arg(v: Val) -> Value {
    v.unwrap_or(Value::Nil)
}

impl<'a> State<'a, '_> {
    fn error(&self, pos: usize, context: String, message: String) -> Error {
        self.error_fail(pos, context, message, None)
    }

    fn error_fail(
        &self,
        pos: usize,
        context: String,
        message: String,
        fail: Option<String>,
    ) -> Error {
        let (line, col) = line_col(&self.tree.src, pos);
        Error::Exec(Box::new(ExecError {
            name: self.tree.parse_name.clone(),
            template: self.tree.name.clone(),
            line,
            col,
            context,
            message,
            fail,
            src: NamedSource::new(&self.tree.parse_name, self.tree.src.to_string()),
            span: (pos.min(self.tree.src.len()), 0).into(),
        }))
    }

    /// Fail if something called from here was nested too deeply.
    fn check_nesting(&self, pos: usize, context: impl FnOnce() -> String) -> R<()> {
        if nesting::exceeded() {
            return Err(self.error(pos, context(), nesting::MESSAGE.into()));
        }
        Ok(())
    }

    fn walk_list(&mut self, dot: &Val, list: &'a [Node]) -> R<Flow> {
        for n in list {
            match self.walk(dot, n)? {
                Flow::Normal => {}
                f => return Ok(f),
            }
        }
        Ok(Flow::Normal)
    }

    fn walk(&mut self, dot: &Val, node: &'a Node) -> R<Flow> {
        let _level = match node {
            Node::If(Control { pipe, .. })
            | Node::With(Control { pipe, .. })
            | Node::Range(Control { pipe, .. }) => {
                let level = nesting::enter();
                self.check_nesting(pipe.pos, || pipe.to_string())?;
                level
            }
            Node::Template { pos, name, .. } => {
                let level = nesting::enter();
                self.check_nesting(*pos, || format!("template {name:?}"))?;
                level
            }
            _ => None,
        };
        match node {
            Node::Text(t) => {
                self.out.push_str(t);
                Ok(Flow::Normal)
            }
            Node::Action(pipe) => {
                let v = self.eval_pipeline(dot, pipe)?;
                if pipe.decl.is_empty() {
                    match v {
                        None => self.out.push_str("<no value>"),
                        Some(Value::String(ref s)) => self.out.push_str(s),
                        Some(v) => {
                            self.out.push_str(&sprint_value(&v));
                            self.check_nesting(pipe.pos, || pipe.to_string())?;
                        }
                    }
                }
                Ok(Flow::Normal)
            }
            Node::If(c) => self.walk_if_with(dot, c, false),
            Node::With(c) => self.walk_if_with(dot, c, true),
            Node::Range(c) => self.walk_range(dot, c),
            Node::Template { pos, name, pipe } => {
                self.walk_template(dot, *pos, name, pipe.as_ref())?;
                Ok(Flow::Normal)
            }
            Node::Break => Ok(Flow::Break),
            Node::Continue => Ok(Flow::Continue),
        }
    }

    fn walk_if_with(&mut self, dot: &Val, c: &'a Control, with: bool) -> R<Flow> {
        let mark = self.vars.len();
        let val = self.eval_pipeline(dot, &c.pipe)?;
        let flow = if is_true(&val) {
            if with {
                self.walk_list(&val, &c.list)?
            } else {
                self.walk_list(dot, &c.list)?
            }
        } else if let Some(e) = &c.else_list {
            self.walk_list(dot, e)?
        } else {
            Flow::Normal
        };
        self.vars.truncate(mark);
        Ok(flow)
    }

    fn walk_range(&mut self, dot: &Val, c: &'a Control) -> R<Flow> {
        let outer = self.vars.len();
        let val = self.eval_pipeline(dot, &c.pipe)?;
        let items: Vec<(Value, Value)> = match val.as_ref().map(Value::resolved) {
            None | Some(Value::Nil) => Vec::new(),
            Some(Value::List(ref l)) => l
                .iter()
                .enumerate()
                .map(|(i, v)| (Value::from(i), v.clone()))
                .collect(),
            Some(Value::Map(ref m)) => m
                .borrow()
                .iter()
                .map(|(k, v)| (Value::from(k.as_str()), v.clone()))
                .collect(),
            Some(Value::Int(n)) => {
                if c.pipe.decl.len() > 1 {
                    return Err(self.error(
                        c.pipe.pos,
                        c.pipe.to_string(),
                        format!("can't use {n} to iterate over more than one variable"),
                    ));
                }
                (0..n.max(0))
                    .map(|i| (Value::Int(i), Value::Int(i)))
                    .collect()
            }
            Some(other) => {
                return Err(self.error(
                    c.pipe.pos,
                    c.pipe.to_string(),
                    format!("range can't iterate over {}", sprint_value(&other)),
                ));
            }
        };
        let mut flow = Flow::Normal;
        if items.is_empty() {
            if let Some(e) = &c.else_list {
                flow = self.walk_list(dot, e)?;
            }
            self.vars.truncate(outer);
            return Ok(flow);
        }
        let mark = self.vars.len();
        for (index, elem) in items {
            let d = &c.pipe.decl;
            if !d.is_empty() {
                if c.pipe.is_assign {
                    let first = if d.len() > 1 {
                        index.clone()
                    } else {
                        elem.clone()
                    };
                    self.set_var(&d[0], Some(first), &c.pipe)?;
                    if d.len() > 1 {
                        self.set_var(&d[1], Some(elem.clone()), &c.pipe)?;
                    }
                } else {
                    let n = self.vars.len();
                    self.vars[n - 1].1 = Some(elem.clone());
                    if d.len() > 1 {
                        self.vars[n - 2].1 = Some(index.clone());
                    }
                }
            }
            let r = self.walk_list(&Some(elem), &c.list)?;
            self.vars.truncate(mark);
            match r {
                Flow::Break => break,
                Flow::Continue | Flow::Normal => {}
            }
        }
        flow = Flow::Normal;
        self.vars.truncate(outer);
        Ok(flow)
    }

    fn walk_template(
        &mut self,
        dot: &Val,
        pos: usize,
        name: &str,
        pipe: Option<&'a Pipe>,
    ) -> R<()> {
        let Some(tree) = self.env.scope.lookup(name) else {
            return Err(self.error(
                pos,
                format!("template {name:?}"),
                format!("template {name:?} not defined"),
            ));
        };
        if self.depth >= self.env.set.max_depth {
            return Err(self.error(
                pos,
                format!("template {name:?}"),
                format!(
                    "exceeded maximum template depth ({})",
                    self.env.set.max_depth
                ),
            ));
        }
        let new_dot = match pipe {
            Some(p) => self.eval_pipeline(dot, p)?,
            None => None,
        };
        let mut st = State {
            env: self.env,
            tree,
            vars: vec![("$".into(), new_dot.clone())],
            out: self.out,
            depth: self.depth + 1,
        };
        st.walk_list(&new_dot, &tree.root)?;
        Ok(())
    }

    fn var_value(&self, name: &str, pos: usize) -> R<Val> {
        for (n, v) in self.vars.iter().rev() {
            if n == name {
                return Ok(v.clone());
            }
        }
        Err(self.error(pos, name.to_string(), format!("undefined variable: {name}")))
    }

    fn set_var(&mut self, name: &str, v: Val, pipe: &Pipe) -> R<()> {
        for (n, slot) in self.vars.iter_mut().rev() {
            if n == name {
                *slot = v;
                return Ok(());
            }
        }
        Err(self.error(
            pipe.pos,
            pipe.to_string(),
            format!("undefined variable: {name}"),
        ))
    }

    fn eval_pipeline(&mut self, dot: &Val, pipe: &'a Pipe) -> R<Val> {
        let Some(_level) = nesting::enter() else {
            nesting::exceeded();
            return Err(self.error(pipe.pos, pipe.to_string(), nesting::MESSAGE.into()));
        };
        let mut value: Option<Val> = None;
        for cmd in &pipe.cmds {
            let v = self.eval_command(dot, cmd, value.as_ref())?;
            // A nil interface becomes an invalid value between commands.
            value = Some(match v {
                Some(Value::Nil) => None,
                other => other,
            });
        }
        let value = value.unwrap_or(None);
        for name in &pipe.decl {
            if pipe.is_assign {
                self.set_var(name, value.clone(), pipe)?;
            } else {
                self.vars.push((name.clone(), value.clone()));
            }
        }
        Ok(value)
    }

    fn not_a_function(&self, cmd: &Command, final_: Option<&Val>) -> R<()> {
        if cmd.args.len() > 1 || final_.is_some() {
            return Err(self.error(
                cmd.pos,
                cmd.to_string(),
                format!("can't give argument to non-function {}", cmd.args[0]),
            ));
        }
        Ok(())
    }

    fn eval_command(&mut self, dot: &Val, cmd: &'a Command, final_: Option<&Val>) -> R<Val> {
        let first = &cmd.args[0];
        match first {
            Arg::Field { idents, .. } => {
                return self.eval_field_chain(dot, dot.clone(), first, idents, &cmd.args, final_);
            }
            Arg::Chain { node, fields, .. } => {
                if matches!(**node, Arg::Nil(_)) {
                    return Err(self.error(
                        first.pos(),
                        first.to_string(),
                        format!("indirection through explicit nil in {first}"),
                    ));
                }
                let recv = self.eval_arg(dot, node)?;
                let recv = if recv.is_nil() { None } else { Some(recv) };
                return self.eval_field_chain(dot, recv, first, fields, &cmd.args, final_);
            }
            Arg::Identifier { name, .. } => {
                return self.eval_function(dot, name, cmd, &cmd.args, final_);
            }
            Arg::Pipe(p) => {
                self.not_a_function(cmd, final_)?;
                return self.eval_pipeline(dot, p);
            }
            Arg::Variable { pos, idents } => {
                let v = self.var_value(&idents[0], *pos)?;
                if idents.len() == 1 {
                    self.not_a_function(cmd, final_)?;
                    return Ok(v);
                }
                return self.eval_field_chain(dot, v, first, &idents[1..], &cmd.args, final_);
            }
            _ => {}
        }
        self.not_a_function(cmd, final_)?;
        match first {
            Arg::Bool(_, b) => Ok(Some(Value::Bool(*b))),
            Arg::Dot(_) => Ok(dot.clone()),
            Arg::Nil(pos) => Err(self.error(*pos, "nil".into(), "nil is not a command".into())),
            Arg::Number(pos, n) => self.ideal_constant(*pos, n).map(Some),
            Arg::String { text, .. } => Ok(Some(Value::from(text.as_str()))),
            _ => unreachable!("handled above"),
        }
    }

    fn ideal_constant(&self, pos: usize, n: &crate::parse::Number) -> R<Value> {
        if n.is_float_literal() {
            return Ok(Value::Float(n.float.unwrap_or(0.0)));
        }
        match n.int {
            Some(i) => Ok(Value::Int(i)),
            None => Err(self.error(pos, n.text.clone(), format!("{} overflows int", n.text))),
        }
    }

    fn eval_arg(&mut self, dot: &Val, arg: &'a Arg) -> R<Value> {
        Ok(match arg {
            Arg::Dot(_) => to_arg(dot.clone()),
            Arg::Nil(_) => Value::Nil,
            Arg::Field { idents, .. } => {
                to_arg(self.eval_field_chain(dot, dot.clone(), arg, idents, &[], None)?)
            }
            Arg::Variable { pos, idents } => {
                let v = self.var_value(&idents[0], *pos)?;
                if idents.len() == 1 {
                    to_arg(v)
                } else {
                    to_arg(self.eval_field_chain(dot, v, arg, &idents[1..], &[], None)?)
                }
            }
            Arg::Pipe(p) => to_arg(self.eval_pipeline(dot, p)?),
            Arg::Identifier { name, pos } => {
                let cmd = Command {
                    pos: *pos,
                    args: Vec::new(),
                };
                to_arg(self.eval_function_cmd(dot, name, &cmd, arg, &[], None)?)
            }
            Arg::Chain { node, fields, .. } => {
                if matches!(**node, Arg::Nil(_)) {
                    return Err(self.error(
                        arg.pos(),
                        arg.to_string(),
                        format!("indirection through explicit nil in {arg}"),
                    ));
                }
                let recv = self.eval_arg(dot, node)?;
                let recv = if recv.is_nil() { None } else { Some(recv) };
                to_arg(self.eval_field_chain(dot, recv, arg, fields, &[], None)?)
            }
            Arg::Bool(_, b) => Value::Bool(*b),
            Arg::Number(pos, n) => self.ideal_constant(*pos, n)?,
            Arg::String { text, .. } => Value::from(text.as_str()),
        })
    }

    fn eval_field_chain(
        &mut self,
        dot: &Val,
        mut recv: Val,
        node: &'a Arg,
        idents: &'a [String],
        args: &'a [Arg],
        final_: Option<&Val>,
    ) -> R<Val> {
        let n = idents.len();
        // Go reports the static type of the receiver: values reached
        // through maps, lists and variables are `interface {}`; only a
        // chain on a function or pipeline result has its concrete type.
        let mut iface = !matches!(node, Arg::Chain { .. });
        for ident in &idents[..n - 1] {
            recv = self.eval_field(dot, ident, node, &[], None, recv, iface)?;
            iface = true;
        }
        self.eval_field(dot, &idents[n - 1], node, args, final_, recv, iface)
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_field(
        &mut self,
        dot: &Val,
        name: &str,
        node: &'a Arg,
        args: &'a [Arg],
        final_: Option<&Val>,
        recv: Val,
        iface: bool,
    ) -> R<Val> {
        let ctx = || node.to_string();
        let Some(recv) = recv else {
            if self.env.set.missing_key == MissingKey::Error {
                return Err(self.error(
                    node.pos(),
                    ctx(),
                    format!("nil data; no entry for key {name:?}"),
                ));
            }
            return Ok(None);
        };
        let has_args = args.len() > 1 || final_.is_some();
        match &recv {
            Value::Nil => Err(self.error(
                node.pos(),
                ctx(),
                format!("nil pointer evaluating interface {{}}.{name}"),
            )),
            Value::Object(o) if o.has_method(name) => {
                let mut argv = Vec::new();
                for a in args.iter().skip(1) {
                    argv.push(self.eval_arg(dot, a)?);
                }
                if let Some(f) = final_ {
                    argv.push(to_arg(f.clone()));
                }
                match o.call_method(name, &argv) {
                    Ok(v) => Ok(Some(v)),
                    Err(e) => {
                        Err(self.error(node.pos(), ctx(), format!("error calling {name}: {e}")))
                    }
                }
            }
            Value::Object(o) => {
                if let Some(v) = o.field(name) {
                    if has_args {
                        return Err(self.error(
                            node.pos(),
                            ctx(),
                            format!("{name} has arguments but cannot be invoked as function"),
                        ));
                    }
                    return Ok(Some(v));
                }
                match o.data() {
                    Some(m @ Value::Map(_)) => self.map_field(&m, name, node, has_args),
                    _ => Err(self.error(
                        node.pos(),
                        ctx(),
                        format!("can't evaluate field {name} in type {}", o.type_name()),
                    )),
                }
            }
            Value::Map(_) => self.map_field(&recv, name, node, has_args),
            other => Err(self.error(
                node.pos(),
                ctx(),
                format!(
                    "can't evaluate field {name} in type {}",
                    if iface {
                        "interface {}".to_string()
                    } else {
                        other.type_name()
                    }
                ),
            )),
        }
    }

    fn map_field(&self, m: &Value, name: &str, node: &Arg, has_args: bool) -> R<Val> {
        if has_args {
            return Err(self.error(
                node.pos(),
                node.to_string(),
                format!("{name} is not a method but has arguments"),
            ));
        }
        match m.get(name) {
            Some(v) => Ok(Some(v)),
            None => match self.env.set.missing_key {
                MissingKey::Invalid => Ok(None),
                MissingKey::Zero => Ok(Some(Value::Nil)),
                MissingKey::Error => Err(self.error(
                    node.pos(),
                    node.to_string(),
                    format!("map has no entry for key {name:?}"),
                )),
            },
        }
    }

    fn eval_function(
        &mut self,
        dot: &Val,
        name: &str,
        cmd: &'a Command,
        args: &'a [Arg],
        final_: Option<&Val>,
    ) -> R<Val> {
        self.eval_function_cmd(dot, name, cmd, &cmd.args[0], args, final_)
    }

    fn eval_function_cmd(
        &mut self,
        dot: &Val,
        name: &str,
        cmd: &Command,
        ident: &Arg,
        args: &'a [Arg],
        final_: Option<&Val>,
    ) -> R<Val> {
        let context = || {
            if cmd.args.is_empty() {
                ident.to_string()
            } else {
                cmd.to_string()
            }
        };
        let rest = if args.is_empty() { args } else { &args[1..] };
        if name == "and" || name == "or" {
            let want = name == "or";
            if rest.is_empty() && final_.is_none() {
                return Err(self.error(
                    cmd.pos,
                    context(),
                    format!("wrong number of args for {name}: want at least 1 got 0"),
                ));
            }
            let mut v = Value::Nil;
            for a in rest {
                v = self.eval_arg(dot, a)?;
                if v.is_true() == want {
                    return Ok(Some(v));
                }
            }
            if let Some(f) = final_ {
                return Ok(f.clone());
            }
            return Ok(Some(v));
        }
        let Some(func) = self.env.set.funcs.get(name).cloned() else {
            return Err(self.error(
                cmd.pos,
                context(),
                format!("{name:?} is not a defined function"),
            ));
        };
        let mut argv = Vec::with_capacity(rest.len() + 1);
        for a in rest {
            argv.push(self.eval_arg(dot, a)?);
        }
        if let Some(f) = final_ {
            argv.push(to_arg(f.clone()));
        }
        let mut cx = Ctx {
            env: self.env,
            depth: self.depth,
        };
        let result = (func.0)(&mut cx, &argv);
        self.check_nesting(cmd.pos, context)?;
        match result {
            Ok(v) => Ok(Some(v)),
            Err(FuncError::Message(m)) => {
                Err(self.error(cmd.pos, context(), format!("error calling {name}: {m}")))
            }
            Err(FuncError::Args(m)) => Err(self.error(cmd.pos, context(), m)),
            Err(FuncError::Fail(m)) => Err(self.error_fail(
                cmd.pos,
                context(),
                format!("error calling {name}: {m}"),
                Some(m),
            )),
            Err(FuncError::Template(e)) => {
                let fail = e.fail_message().map(str::to_string);
                Err(self.error_fail(
                    cmd.pos,
                    context(),
                    format!("error calling {name}: {e}"),
                    fail,
                ))
            }
        }
    }
}

// SPDX-License-Identifier: Apache-2.0
//! The dynamic value model templates operate on.
//!
//! [`Value`] mirrors the Go types Helm charts see: `nil`, `bool`, `int`,
//! `float64`, `string`, `[]interface{}` and `map[string]interface{}`.
//! Integers and floats are distinct (Go compares them as different types and
//! prints them differently). Maps are always ordered by key, which is how Go
//! prints, ranges over and serializes them.
//!
//! Maps have reference semantics like Go maps: `set`/`unset`/`merge` mutate
//! the map in place and every holder of the value sees the change. Lists are
//! immutable (no template function mutates a slice in place).
//!
//! [`Object`] covers Go structs with methods (`.Files`, `.Capabilities`, a
//! parsed semver, ...): fields, methods and a formatting hook.

use crate::nesting;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::rc::Rc;

/// An ordered string-keyed map, the template counterpart of
/// `map[string]interface{}`.
pub type Map = BTreeMap<String, Value>;

/// A Go-like dynamic value.
#[derive(Clone, Default)]
pub enum Value {
    /// The nil interface (`<nil>`); also YAML/JSON `null`.
    #[default]
    Nil,
    Bool(bool),
    /// Go `int`/`int64`.
    Int(i64),
    /// Go `float64`.
    Float(f64),
    String(Rc<str>),
    List(Rc<Vec<Value>>),
    /// A map with shared, mutable contents (Go map semantics).
    Map(Rc<RefCell<Map>>),
    /// A host object with fields and methods.
    Object(Rc<dyn Object>),
}

/// A host object exposed to templates, the counterpart of a Go struct or
/// named type with methods.
pub trait Object: fmt::Debug {
    /// Go type name, used by `typeOf`, `%T` and error messages.
    fn type_name(&self) -> String;

    /// Look up an exported field (`.Name`). `None` if there is no such field.
    fn field(&self, _name: &str) -> Option<Value> {
        None
    }

    /// Whether `name` is a method of this object.
    fn has_method(&self, _name: &str) -> bool {
        false
    }

    /// Call method `name` with the evaluated arguments.
    fn call_method(&self, name: &str, _args: &[Value]) -> Result<Value, String> {
        Err(format!(
            "can't call method {name} on type {}",
            self.type_name()
        ))
    }

    /// The underlying data for ranging, indexing, `len`, comparisons and
    /// serialization, when the object wraps a map or slice (Go named
    /// map/slice types with methods).
    fn data(&self) -> Option<Value> {
        None
    }

    /// `%v` formatting. Defaults to the data value, else `{...}`.
    fn format(&self) -> String {
        match self.data() {
            Some(v) => crate::gofmt::sprint_value(&v),
            None => format!("{{{}}}", self.type_name()),
        }
    }

    /// Downcasting hook for functions that accept specific objects.
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        None
    }

    /// Kind reported by `kindOf`.
    fn kind(&self) -> &'static str {
        match self.data() {
            Some(Value::Map(_)) => "map",
            Some(Value::List(_)) => "slice",
            _ => "struct",
        }
    }
}

/// Frees nested lists and maps one by one: the derived code would call
/// itself once per level, and a loop in a template makes any number of them.
impl Drop for Value {
    fn drop(&mut self) {
        fn take(v: &mut Value, out: &mut Vec<Value>) {
            match v {
                Value::List(l) => {
                    if let Some(l) = Rc::get_mut(l) {
                        out.append(l);
                    }
                }
                Value::Map(m) => {
                    if let Some(m) = Rc::get_mut(m) {
                        out.extend(std::mem::take(m.get_mut()).into_values());
                    }
                }
                _ => {}
            }
        }
        let mut rest = Vec::new();
        take(self, &mut rest);
        while let Some(mut v) = rest.pop() {
            take(&mut v, &mut rest);
        }
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nil => f.write_str("Nil"),
            Self::Bool(b) => write!(f, "Bool({b})"),
            Self::Int(i) => write!(f, "Int({i})"),
            Self::Float(x) => write!(f, "Float({x})"),
            Self::String(s) => write!(f, "String({s:?})"),
            Self::List(l) => f.debug_list().entries(l.iter()).finish(),
            Self::Map(m) => f.debug_map().entries(m.borrow().iter()).finish(),
            Self::Object(o) => write!(f, "Object({o:?})"),
        }
    }
}

impl fmt::Display for Value {
    /// Go `%v` formatting.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&crate::gofmt::sprint_value(self))
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Self::Bool(b)
    }
}
impl From<i64> for Value {
    fn from(i: i64) -> Self {
        Self::Int(i)
    }
}
impl From<i32> for Value {
    fn from(i: i32) -> Self {
        Self::Int(i64::from(i))
    }
}
impl From<usize> for Value {
    fn from(i: usize) -> Self {
        Self::Int(i64::try_from(i).unwrap_or(i64::MAX))
    }
}
impl From<f64> for Value {
    fn from(x: f64) -> Self {
        Self::Float(x)
    }
}
impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Self::String(Rc::from(s))
    }
}
impl From<String> for Value {
    fn from(s: String) -> Self {
        Self::String(Rc::from(s))
    }
}
impl From<Vec<Value>> for Value {
    fn from(v: Vec<Value>) -> Self {
        Self::List(Rc::new(v))
    }
}
impl From<Map> for Value {
    fn from(m: Map) -> Self {
        Self::Map(Rc::new(RefCell::new(m)))
    }
}

impl Value {
    /// A new, empty map value.
    pub fn new_map() -> Self {
        Self::from(Map::new())
    }

    /// Wrap a host object.
    pub fn object(o: impl Object + 'static) -> Self {
        Self::Object(Rc::new(o))
    }

    pub fn is_nil(&self) -> bool {
        matches!(self, Self::Nil)
    }

    /// The string contents, if this is a string.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    /// The underlying map/list for objects that wrap data; `self` otherwise.
    #[must_use]
    pub fn resolved(&self) -> Value {
        match self {
            Self::Object(o) => o.data().unwrap_or_else(|| self.clone()),
            _ => self.clone(),
        }
    }

    /// Go type name (`typeOf`, `%T`).
    pub fn type_name(&self) -> String {
        match self {
            Self::Nil => "<nil>".into(),
            Self::Bool(_) => "bool".into(),
            Self::Int(_) => "int".into(),
            Self::Float(_) => "float64".into(),
            Self::String(_) => "string".into(),
            Self::List(_) => "[]interface {}".into(),
            Self::Map(_) => "map[string]interface {}".into(),
            Self::Object(o) => o.type_name(),
        }
    }

    /// Go reflect kind name (`kindOf`).
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Nil => "invalid",
            Self::Bool(_) => "bool",
            Self::Int(_) => "int",
            Self::Float(_) => "float64",
            Self::String(_) => "string",
            Self::List(_) => "slice",
            Self::Map(_) => "map",
            Self::Object(o) => o.kind(),
        }
    }

    /// Go template truthiness (`if`, `with`, `and`, `or`, `not`).
    pub fn is_true(&self) -> bool {
        match self {
            Self::Nil => false,
            Self::Bool(b) => *b,
            Self::Int(i) => *i != 0,
            Self::Float(x) => *x != 0.0,
            Self::String(s) => !s.is_empty(),
            Self::List(l) => !l.is_empty(),
            Self::Map(m) => !m.borrow().is_empty(),
            Self::Object(o) => match o.data() {
                Some(v) => v.is_true(),
                None => true,
            },
        }
    }

    /// sprig `empty`: Go zero values and empty collections.
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Object(o) => o.data().is_some_and(|v| v.is_empty()),
            other => !other.is_true(),
        }
    }

    /// Length of strings (bytes), lists and maps.
    pub fn len(&self) -> Option<usize> {
        match self.resolved() {
            Self::String(ref s) => Some(s.len()),
            Self::List(ref l) => Some(l.len()),
            Self::Map(ref m) => Some(m.borrow().len()),
            _ => None,
        }
    }

    /// Go `reflect.DeepEqual` on the template value model.
    pub fn deep_equal(&self, other: &Value) -> bool {
        let Some(_level) = nesting::enter() else {
            return false;
        };
        match (self.resolved(), other.resolved()) {
            (Self::Nil, Self::Nil) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            #[allow(clippy::float_cmp)]
            (Self::Float(a), Self::Float(b)) => a == b,
            (Self::String(ref a), Self::String(ref b)) => a == b,
            (Self::List(ref a), Self::List(ref b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.deep_equal(y))
            }
            (Self::Map(ref a), Self::Map(ref b)) => {
                if Rc::ptr_eq(a, b) {
                    return true;
                }
                let (a, b) = (a.borrow(), b.borrow());
                a.len() == b.len()
                    && a.iter()
                        .zip(b.iter())
                        .all(|((ka, va), (kb, vb))| ka == kb && va.deep_equal(vb))
            }
            (Self::Object(ref a), Self::Object(ref b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// A deep copy: maps and lists are duplicated recursively.
    #[must_use]
    pub fn deep_copy(&self) -> Value {
        let Some(_level) = nesting::enter() else {
            return Self::Nil;
        };
        match self {
            Self::List(l) => Self::from(l.iter().map(Value::deep_copy).collect::<Vec<_>>()),
            Self::Map(m) => Self::from(
                m.borrow()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.deep_copy()))
                    .collect::<Map>(),
            ),
            other => other.clone(),
        }
    }

    /// Convert from JSON. Integers stay integers; other numbers become floats.
    pub fn from_json(v: &serde_json::Value) -> Value {
        match v {
            serde_json::Value::Null => Self::Nil,
            serde_json::Value::Bool(b) => Self::Bool(*b),
            serde_json::Value::Number(n) => match n.as_i64() {
                Some(i) if !n.is_f64() => Self::Int(i),
                _ => Self::Float(n.as_f64().unwrap_or(0.0)),
            },
            serde_json::Value::String(s) => Self::from(s.as_str()),
            serde_json::Value::Array(a) => {
                Self::from(a.iter().map(Self::from_json).collect::<Vec<_>>())
            }
            serde_json::Value::Object(o) => Self::from(
                o.iter()
                    .map(|(k, v)| (k.clone(), Self::from_json(v)))
                    .collect::<Map>(),
            ),
        }
    }

    /// Convert to JSON. Objects serialize their data, else `null`;
    /// non-finite floats become `null`.
    pub fn to_json(&self) -> serde_json::Value {
        let Some(_level) = nesting::enter() else {
            return serde_json::Value::Null;
        };
        match self {
            Self::Nil => serde_json::Value::Null,
            Self::Bool(b) => serde_json::Value::Bool(*b),
            Self::Int(i) => serde_json::Value::from(*i),
            Self::Float(x) => serde_json::Number::from_f64(*x)
                .map_or(serde_json::Value::Null, serde_json::Value::Number),
            Self::String(s) => serde_json::Value::String(s.to_string()),
            Self::List(l) => serde_json::Value::Array(l.iter().map(Value::to_json).collect()),
            Self::Map(m) => serde_json::Value::Object(
                m.borrow()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.to_json()))
                    .collect(),
            ),
            Self::Object(o) => o.data().map_or(serde_json::Value::Null, |d| d.to_json()),
        }
    }

    /// Look up `key` in a map value.
    pub fn get(&self, key: &str) -> Option<Value> {
        match self.resolved() {
            Self::Map(ref m) => m.borrow().get(key).cloned(),
            _ => None,
        }
    }

    /// The map's contents, if this is a map.
    pub fn as_map(&self) -> Option<Rc<RefCell<Map>>> {
        match self.resolved() {
            Self::Map(ref m) => Some(m.clone()),
            _ => None,
        }
    }

    /// The list's items, if this is a list.
    pub fn as_list(&self) -> Option<Rc<Vec<Value>>> {
        match self.resolved() {
            Self::List(ref l) => Some(l.clone()),
            _ => None,
        }
    }
}

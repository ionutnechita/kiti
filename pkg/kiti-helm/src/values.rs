// SPDX-License-Identifier: Apache-2.0
//! Values coalescing and dependency processing with Helm's semantics
//! (`chartutil.CoalesceValues`, `ProcessDependenciesWithMerge`).

use kiti_gotmpl::{Map, Value};

use crate::chart::{Chart, Metadata};
use crate::error::{Error, Result};

const GLOBAL: &str = "global";

/// A chart as seen during one render: metadata and values are mutable
/// (aliases rename charts, import-values rewrite values).
#[derive(Debug, Clone)]
pub(crate) struct Node<'c> {
    pub chart: &'c Chart,
    pub meta: Metadata,
    pub values: Value,
    pub deps: Vec<Node<'c>>,
}

impl<'c> Node<'c> {
    pub(crate) fn new(chart: &'c Chart) -> Self {
        Self {
            chart,
            meta: chart.metadata.clone(),
            values: Value::from_json(&chart.values),
            deps: chart.dependencies.iter().map(Node::new).collect(),
        }
    }

    pub(crate) fn name(&self) -> &str {
        &self.meta.name
    }
}

fn is_table(v: &Value) -> bool {
    matches!(v, Value::Map(_))
}

fn map_of(v: &Value) -> std::rc::Rc<std::cell::RefCell<Map>> {
    v.as_map().expect("table")
}

/// `chartutil.CoalesceValues`: user values over chart defaults, nulls
/// delete keys.
pub(crate) fn coalesce_values(node: &Node<'_>, vals: &Value) -> Result<Value> {
    let dest = if is_table(vals) {
        vals.deep_copy()
    } else {
        Value::new_map()
    };
    coalesce(node, dest, false)
}

/// `chartutil.MergeValues`: like [`coalesce_values`] but nulls are kept.
fn merge_values(node: &Node<'_>) -> Result<Value> {
    coalesce(node, Value::new_map(), true)
}

fn coalesce(node: &Node<'_>, dest: Value, merge: bool) -> Result<Value> {
    coalesce_chart_values(node, &dest, merge);
    coalesce_deps(node, dest, merge)
}

fn coalesce_deps(node: &Node<'_>, dest: Value, merge: bool) -> Result<Value> {
    let dm = map_of(&dest);
    for sub in &node.deps {
        let name = sub.name().to_string();
        let existing = dm.borrow().get(&name).cloned();
        let dv = match existing {
            None => {
                let m = Value::new_map();
                dm.borrow_mut().insert(name.clone(), m.clone());
                m
            }
            Some(v) if is_table(&v) => v,
            Some(v) => {
                return Err(Error::values(format!(
                    "type mismatch on {name}: %!t({}={})",
                    v.type_name().trim_start_matches("[]interface {}"),
                    kiti_gotmpl::gofmt::sprint_value(&v)
                )));
            }
        };
        coalesce_globals(&dv, &dest);
        let merged = coalesce(sub, dv, merge)?;
        dm.borrow_mut().insert(name, merged);
    }
    Ok(dest)
}

fn coalesce_globals(dest: &Value, src: &Value) {
    let dm = map_of(dest);
    let dg = match dm.borrow().get(GLOBAL) {
        None => Value::new_map(),
        Some(v) if is_table(v) => v.clone(),
        Some(_) => return,
    };
    let sg = match map_of(src).borrow().get(GLOBAL) {
        None => Value::new_map(),
        Some(v) if is_table(v) => v.clone(),
        Some(_) => return,
    };
    let dgm = map_of(&dg);
    let entries: Vec<(String, Value)> = map_of(&sg)
        .borrow()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (key, val) in entries {
        if is_table(&val) {
            let vv = Value::from(map_of(&val).borrow().clone());
            let destv = dgm.borrow().get(&key).cloned();
            match destv {
                None => {
                    dgm.borrow_mut().insert(key, vv);
                }
                Some(d) if is_table(&d) => {
                    coalesce_tables(&vv, &d, true);
                    dgm.borrow_mut().insert(key, vv);
                }
                Some(_) => {}
            }
        } else if dgm.borrow().get(&key).is_some_and(is_table) {
            // A table is never replaced by a scalar.
        } else {
            dgm.borrow_mut().insert(key, val);
        }
    }
    dm.borrow_mut().insert(GLOBAL.into(), dg);
}

fn coalesce_chart_values(node: &Node<'_>, v: &Value, merge: bool) {
    let vc = node.values.deep_copy();
    let Some(vcm) = vc.as_map() else { return };
    let vm = map_of(v);
    for (key, val) in vcm.borrow().iter() {
        let existing = vm.borrow().get(key).cloned();
        match existing {
            Some(Value::Nil) if !merge => {
                vm.borrow_mut().remove(key);
            }
            Some(dest @ Value::Map(_)) => {
                if is_table(val) {
                    let merge = merge || node.deps.iter().any(|d| d.name() == key);
                    coalesce_tables(&dest, val, merge);
                }
            }
            Some(_) => {}
            None => {
                vm.borrow_mut().insert(key.clone(), val.clone());
            }
        }
    }
}

/// `coalesceTablesFullKey`: merge `src` into `dst`; `dst` wins.
pub(crate) fn coalesce_tables(dst: &Value, src: &Value, merge: bool) {
    let (Some(dm), Some(sm)) = (dst.as_map(), src.as_map()) else {
        return;
    };
    if std::rc::Rc::ptr_eq(&dm, &sm) {
        return;
    }
    let entries: Vec<(String, Value)> = sm
        .borrow()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (key, val) in entries {
        let existing = dm.borrow().get(&key).cloned();
        match existing {
            Some(Value::Nil) if !merge => {
                dm.borrow_mut().remove(&key);
            }
            None => {
                dm.borrow_mut().insert(key, val);
            }
            Some(dv) => {
                if is_table(&val) && is_table(&dv) {
                    coalesce_tables(&dv, &val, merge);
                }
            }
        }
    }
}

/// `Values.Table`: the map at a dotted path.
pub(crate) fn table(v: &Value, path: &str) -> Option<Value> {
    let mut cur = v.clone();
    for seg in path.split('.') {
        let next = cur.as_map()?.borrow().get(seg).cloned()?;
        if !is_table(&next) {
            return None;
        }
        cur = next;
    }
    Some(cur)
}

/// `Values.PathValue`: a non-table value at a dotted path.
fn path_value(v: &Value, path: &str) -> Option<Value> {
    let (parent, key) = match path.rsplit_once('.') {
        Some((p, k)) => (table(v, p)?, k),
        None => (v.clone(), path),
    };
    let val = parent.as_map()?.borrow().get(key).cloned()?;
    (!is_table(&val)).then_some(val)
}

fn compatible(constraint: &str, version: &str) -> bool {
    kiti_gotmpl::semver::matches(constraint, version).unwrap_or(false)
}

/// Fail if a declared dependency has no chart in `charts/`.
pub(crate) fn check_dependencies(node: &Node<'_>) -> Result<()> {
    let missing: Vec<&str> = node
        .meta
        .dependencies
        .iter()
        .filter(|r| !node.deps.iter().any(|d| d.name() == r.name))
        .map(|r| r.name.as_str())
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(Error::Dependency {
            message: format!(
                "found in Chart.yaml, but missing in charts/ directory: {}",
                missing.join(", ")
            ),
        })
    }
}

/// `chartutil.ProcessDependenciesWithMerge`.
pub(crate) fn process_dependencies(node: &mut Node<'_>, vals: &Value) -> Result<()> {
    process_enabled(node, vals, "")?;
    process_import_values_rec(node)
}

fn process_enabled(node: &mut Node<'_>, vals: &Value, path: &str) -> Result<()> {
    if node.meta.dependencies.is_empty() {
        return Ok(());
    }
    let original = std::mem::take(&mut node.deps);
    let mut deps: Vec<Node<'_>> = original
        .iter()
        .filter(|existing| {
            !node.meta.dependencies.iter().any(|req| {
                existing.name() == req.name && compatible(&req.version, &existing.meta.version)
            })
        })
        .cloned()
        .collect();
    for req in &mut node.meta.dependencies {
        if let Some(c) = original
            .iter()
            .find(|c| c.name() == req.name && compatible(&req.version, &c.meta.version))
        {
            let mut copy = c.clone();
            if !req.alias.is_empty() {
                copy.meta.name.clone_from(&req.alias);
            }
            deps.push(copy);
        }
        if !req.alias.is_empty() {
            req.name.clone_from(&req.alias);
        }
    }
    node.deps = deps;
    for r in &mut node.meta.dependencies {
        r.enabled = true;
    }
    let cvals = coalesce_values(node, vals)?;
    // Tags.
    if let Some(tags) = table(&cvals, "tags") {
        let tm = map_of(&tags);
        for r in &mut node.meta.dependencies {
            let (mut has_true, mut has_false) = (false, false);
            for k in &r.tags {
                if let Some(Value::Bool(b)) = tm.borrow().get(k) {
                    if *b {
                        has_true = true;
                    } else {
                        has_false = true;
                    }
                }
            }
            r.enabled = has_true || !has_false;
        }
    }
    // Conditions.
    for r in &mut node.meta.dependencies {
        for c in r.condition.trim().split(',') {
            if c.is_empty() {
                continue;
            }
            if let Some(Value::Bool(b)) = path_value(&cvals, &format!("{path}{c}")) {
                r.enabled = b;
                break;
            }
        }
    }
    let disabled: Vec<String> = node
        .meta
        .dependencies
        .iter()
        .filter(|r| !r.enabled)
        .map(|r| r.name.clone())
        .collect();
    node.deps
        .retain(|d| !disabled.iter().any(|n| n == d.name()));
    node.meta
        .dependencies
        .retain(|r| !disabled.contains(&r.name));
    for t in &mut node.deps {
        let sub = format!("{path}{}.", t.name());
        process_enabled(t, &cvals, &sub)?;
    }
    Ok(())
}

fn path_to_map(path: &str, data: Value) -> Value {
    if path == "." {
        return data;
    }
    let mut cur = data;
    for seg in path.split('.').rev() {
        let mut m = Map::new();
        m.insert(seg.to_string(), cur);
        cur = Value::from(m);
    }
    cur
}

fn process_import_values_rec(node: &mut Node<'_>) -> Result<()> {
    for d in &mut node.deps {
        process_import_values_rec(d)?;
    }
    if node.meta.dependencies.is_empty() {
        return Ok(());
    }
    let cvals = merge_values(node)?;
    let b = Value::new_map();
    for r in &mut node.meta.dependencies {
        let mut out = Vec::new();
        for riv in &r.import_values {
            match riv {
                serde_json::Value::Object(iv) => {
                    let show = |k: &str| match iv.get(k) {
                        None | Some(serde_json::Value::Null) => "<nil>".to_string(),
                        Some(serde_json::Value::String(s)) => s.clone(),
                        Some(other) => kiti_gotmpl::gofmt::sprint_value(&Value::from_json(other)),
                    };
                    let (child, parent) = (show("child"), show("parent"));
                    out.push(serde_json::json!({"child": child, "parent": parent}));
                    if let Some(vv) = table(&cvals, &format!("{}.{child}", r.name)) {
                        coalesce_tables(&b, &path_to_map(&parent, vv), true);
                    }
                }
                serde_json::Value::String(iv) => {
                    let child = format!("exports.{iv}");
                    out.push(serde_json::json!({"child": child, "parent": "."}));
                    if let Some(vm) = table(&cvals, &format!("{}.{child}", r.name)) {
                        coalesce_tables(&b, &vm, true);
                    }
                }
                _ => {}
            }
        }
        r.import_values = out;
    }
    let merged = cvals.deep_copy();
    coalesce_tables(&merged, &b, true);
    node.values = merged;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::yaml::from_yaml;

    #[test]
    fn coalesce_tables_semantics() {
        let dst = from_yaml("a: 1\nb: null\nc: {x: 1}\n").unwrap();
        let src = from_yaml("a: 2\nb: 3\nc: {z: 2}\nd: 4\n").unwrap();
        coalesce_tables(&dst, &src, false);
        assert_eq!(
            kiti_gotmpl::gofmt::sprint_value(&dst),
            "map[a:1 c:map[x:1 z:2] d:4]"
        );
    }
}

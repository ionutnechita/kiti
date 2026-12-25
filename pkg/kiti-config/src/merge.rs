// SPDX-License-Identifier: Apache-2.0
//! Layer merging, on untyped YAML values.
//!
//! Rules (`overlay` wins):
//! 1. mapping + mapping → merged key by key, recursively;
//! 2. list + list where every item of both is a mapping with a string
//!    `name` → merged by `name` (matching items merged recursively, new
//!    items appended in overlay order);
//! 3. anything else → overlay replaces base (including `null`, which is
//!    how a layer clears an inherited value).

use serde_norway::{Mapping, Value};

pub fn merge(base: &mut Value, overlay: Value) {
    match (base, overlay) {
        (Value::Mapping(b), Value::Mapping(o)) => merge_mappings(b, o),
        (Value::Sequence(b), Value::Sequence(o)) if is_named(b) && is_named(&o) => {
            for item in o {
                let name = item_name(&item).map(str::to_owned);
                match b.iter_mut().find(|x| item_name(x) == name.as_deref()) {
                    Some(existing) => merge(existing, item),
                    None => b.push(item),
                }
            }
        }
        (b, o) => *b = o,
    }
}

fn merge_mappings(base: &mut Mapping, overlay: Mapping) {
    for (k, v) in overlay {
        match base.get_mut(&k) {
            Some(existing) => merge(existing, v),
            None => {
                base.insert(k, v);
            }
        }
    }
}

/// Fold `spec.nodeDefaults.ssh` into every node of `spec.nodes` (after
/// all layers are merged). A node's own `ssh` fields win; `key` and
/// `password` are one setting (a node setting either inherits neither);
/// `jump` is never merged field by field; `ssh: null` opts a node out; the
/// node a default `jump.node` names does not jump through itself.
pub(crate) fn apply_node_defaults(doc: &mut Value) {
    let Some(spec) = doc.get_mut("spec").and_then(Value::as_mapping_mut) else {
        return;
    };
    let Some(defaults) = spec
        .get("nodeDefaults")
        .and_then(|d| d.get("ssh"))
        .and_then(Value::as_mapping)
        .cloned()
    else {
        return;
    };
    let Some(Value::Sequence(nodes)) = spec.get_mut("nodes") else {
        return;
    };
    for node in nodes {
        let Some(n) = node.as_mapping_mut() else {
            continue;
        };
        let mut d = defaults.clone();
        let own_name = n.get("name").and_then(Value::as_str);
        let jump_node = d
            .get("jump")
            .and_then(|j| j.get("node"))
            .and_then(Value::as_str);
        if own_name.is_some() && own_name == jump_node {
            d.remove("jump");
        }
        match n.get_mut("ssh") {
            Some(Value::Null) => {
                n.remove("ssh");
            }
            Some(Value::Mapping(own)) => {
                if own.contains_key("key") || own.contains_key("password") {
                    d.remove("key");
                    d.remove("password");
                }
                for (k, v) in d {
                    if !own.contains_key(&k) {
                        own.insert(k, v);
                    }
                }
            }
            // Not a mapping: left for the type check to report.
            Some(_) => {}
            None if d.is_empty() => {}
            None => {
                n.insert(Value::from("ssh"), Value::Mapping(d));
            }
        }
    }
}

fn item_name(v: &Value) -> Option<&str> {
    v.as_mapping()?.get("name")?.as_str()
}

fn is_named(items: &[Value]) -> bool {
    items.iter().all(|i| item_name(i).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn y(s: &str) -> Value {
        serde_norway::from_str(s).unwrap()
    }

    fn merged(base: &str, overlay: &str) -> Value {
        let mut b = y(base);
        merge(&mut b, y(overlay));
        b
    }

    #[test]
    fn mappings_merge_deeply() {
        assert_eq!(
            merged("a: {b: 1, c: 2}", "a: {c: 3, d: 4}"),
            y("a: {b: 1, c: 3, d: 4}")
        );
    }

    #[test]
    fn plain_lists_are_replaced() {
        assert_eq!(merged("a: [1, 2]", "a: [3]"), y("a: [3]"));
    }

    #[test]
    fn named_lists_merge_by_name() {
        let out = merged(
            "s: [{name: x, v: 1}, {name: y, v: 1}]",
            "s: [{name: y, v: 2, w: 3}, {name: z}]",
        );
        assert_eq!(
            out,
            y("s: [{name: x, v: 1}, {name: y, v: 2, w: 3}, {name: z}]")
        );
    }

    #[test]
    fn mixed_lists_are_replaced() {
        assert_eq!(merged("s: [{name: x}]", "s: [{v: 1}]"), y("s: [{v: 1}]"));
    }

    fn with_defaults(doc: &str) -> Value {
        let mut v = y(doc);
        apply_node_defaults(&mut v);
        v
    }

    fn ssh_of(v: &Value, i: usize) -> &Value {
        &v["spec"]["nodes"][i]["ssh"]
    }

    #[test]
    fn node_defaults_fill_missing_ssh_fields() {
        let v = with_defaults(
            "spec:
  nodeDefaults:
    ssh: {user: kiti, port: 2222, key: {file: id}, jump: {node: bastion}}
  nodes:
  - {name: bastion}
  - {name: a, ssh: {hostKey: ssh-ed25519 AAAA}}
  - {name: b, ssh: {user: root, password: {env: PW}}}
  - {name: c, ssh: {jump: {address: 10.0.0.1, user: j}}}
  - {name: d, ssh: null}",
        );
        assert_eq!(
            ssh_of(&v, 0),
            &y("{user: kiti, port: 2222, key: {file: id}}"),
            "the jump host does not jump through itself"
        );
        assert_eq!(
            ssh_of(&v, 1),
            &y(
                "{hostKey: ssh-ed25519 AAAA, user: kiti, port: 2222, key: {file: id}, jump: {node: bastion}}"
            )
        );
        assert_eq!(
            ssh_of(&v, 2),
            &y("{user: root, password: {env: PW}, port: 2222, jump: {node: bastion}}"),
            "own password: no default key"
        );
        assert_eq!(
            ssh_of(&v, 3),
            &y("{jump: {address: 10.0.0.1, user: j}, user: kiti, port: 2222, key: {file: id}}"),
            "jump is taken whole"
        );
        assert!(v["spec"]["nodes"][4].get("ssh").is_none(), "opted out");
    }

    #[test]
    fn no_defaults_changes_nothing() {
        let doc = "spec: {nodes: [{name: a}]}";
        assert_eq!(with_defaults(doc), y(doc));
    }

    #[test]
    fn null_clears() {
        assert_eq!(merged("a: {b: 1}", "a: null"), y("a: null"));
    }
}

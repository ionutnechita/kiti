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

    #[test]
    fn null_clears() {
        assert_eq!(merged("a: {b: 1}", "a: null"), y("a: null"));
    }
}

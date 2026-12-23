// SPDX-License-Identifier: Apache-2.0
//! Step dependencies.

use std::collections::{BTreeSet, HashMap};

use kiti_api::v1alpha1::WorkflowStep;
use serde_json::Value;

/// Dependencies between the steps of one workflow, by step index.
#[derive(Clone, Debug)]
pub struct Graph {
    /// `deps[i]`: steps `i` waits for.
    pub deps: Vec<BTreeSet<usize>>,
    /// `dependents[i]`: steps waiting for `i`.
    pub dependents: Vec<BTreeSet<usize>>,
}

/// A dependency that does not name a step.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Dangling {
    pub step: usize,
    pub target: String,
    /// Inferred from a reference rather than listed in `needs`.
    pub inferred: bool,
}

impl Graph {
    /// Build the graph. Unknown targets are returned instead of failing so
    /// that validation can report all of them.
    pub(crate) fn build(steps: &[WorkflowStep]) -> (Self, Vec<Dangling>) {
        // On duplicate ids (reported by validation) the first one wins.
        let mut index: HashMap<&str, usize> = HashMap::new();
        for (i, s) in steps.iter().enumerate() {
            index.entry(s.id.as_str()).or_insert(i);
        }
        let n = steps.len();
        let mut deps = vec![BTreeSet::new(); n];
        let mut dangling = Vec::new();
        for (i, s) in steps.iter().enumerate() {
            let explicit = s.needs.iter().map(|t| (t.clone(), false));
            let inferred = references(s).into_iter().map(|t| (t, true));
            for (target, inferred) in explicit.chain(inferred) {
                match index.get(target.as_str()) {
                    Some(&j) => {
                        deps[i].insert(j);
                    }
                    None => dangling.push(Dangling {
                        step: i,
                        target,
                        inferred,
                    }),
                }
            }
        }
        let mut dependents = vec![BTreeSet::new(); n];
        for (i, d) in deps.iter().enumerate() {
            for &j in d {
                dependents[j].insert(i);
            }
        }
        (Self { deps, dependents }, dangling)
    }

    /// Steps grouped into levels: every step's dependencies are in earlier
    /// levels. `Err` holds the steps on or behind a cycle.
    pub fn levels(&self) -> Result<Vec<Vec<usize>>, Vec<usize>> {
        let n = self.deps.len();
        let mut left: Vec<usize> = self.deps.iter().map(BTreeSet::len).collect();
        let mut done = vec![false; n];
        let mut levels = Vec::new();
        let mut current: Vec<usize> = (0..n).filter(|&i| left[i] == 0).collect();
        while !current.is_empty() {
            let mut next = Vec::new();
            for &i in &current {
                done[i] = true;
                for &d in &self.dependents[i] {
                    left[d] -= 1;
                    if left[d] == 0 {
                        next.push(d);
                    }
                }
            }
            next.sort_unstable();
            levels.push(std::mem::replace(&mut current, next));
        }
        let stuck: Vec<usize> = (0..n).filter(|&i| !done[i]).collect();
        if stuck.is_empty() {
            Ok(levels)
        } else {
            Err(stuck)
        }
    }
}

/// Step ids referenced as `steps.<id>` in the step's templates.
pub(crate) fn references(step: &WorkflowStep) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let Some(c) = &step.condition {
        scan(c, &mut out);
    }
    walk(&step.with, &mut |s| scan(s, &mut out));
    out
}

pub(crate) fn walk(v: &Value, f: &mut impl FnMut(&str)) {
    match v {
        Value::String(s) => f(s),
        Value::Array(a) => a.iter().for_each(|v| walk(v, f)),
        Value::Object(o) => o.values().for_each(|v| walk(v, f)),
        _ => {}
    }
}

fn scan(text: &str, out: &mut BTreeSet<String>) {
    const KEY: &str = "steps.";
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(pos) = text[from..].find(KEY) {
        let start = from + pos;
        let ident_before = start > 0 && {
            let b = bytes[start - 1];
            b.is_ascii_alphanumeric() || b == b'_' || b == b'.'
        };
        let id_start = start + KEY.len();
        let id_len = text[id_start..]
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        if !ident_before && id_len > 0 {
            out.insert(text[id_start..id_start + id_len].to_owned());
        }
        from = id_start;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs(s: &str) -> Vec<String> {
        let mut out = BTreeSet::new();
        scan(s, &mut out);
        out.into_iter().collect()
    }

    #[test]
    fn finds_references() {
        assert_eq!(
            refs("{{ steps.a.outputs.x }}/{{steps.b_2.status}}"),
            ["a", "b_2"]
        );
        assert_eq!(refs("mysteps.a, x.steps.b, steps."), Vec::<String>::new());
        assert_eq!(refs("steps.a == 'ok' and steps.a.outputs"), ["a"]);
    }
}

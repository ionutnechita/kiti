// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use kiti_api::v1alpha1::{ExecutorSpec, Node, Role, Targets};
use kiti_exec::Transport;
use serde::Serialize;

use crate::ExecutorError;

/// A machine commands can run on.
#[derive(Clone)]
pub struct Target {
    pub name: String,
    /// `None` for the Day-0 host.
    pub node: Option<Node>,
    pub transport: Arc<dyn Transport>,
}

impl fmt::Debug for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Target")
            .field("name", &self.name)
            .field("is_node", &self.node.is_some())
            .finish_non_exhaustive()
    }
}

impl Target {
    pub fn day0(transport: Arc<dyn Transport>) -> Self {
        Self {
            name: transport.target().to_owned(),
            node: None,
            transport,
        }
    }

    pub fn node(node: Node, transport: Arc<dyn Transport>) -> Self {
        Self {
            name: node.name.clone(),
            node: Some(node),
            transport,
        }
    }

    /// Template context view: what a spec may reference as `node`.
    pub(crate) fn node_view(&self) -> Option<NodeView<'_>> {
        self.node.as_ref().map(|n| NodeView {
            name: &n.name,
            address: n.address.to_string(),
            roles: n.roles.iter().copied().collect(),
            labels: &n.labels,
        })
    }
}

/// The subset of a node exposed to templates (no credentials).
#[derive(Serialize)]
pub(crate) struct NodeView<'a> {
    name: &'a str,
    address: String,
    roles: Vec<Role>,
    labels: &'a BTreeMap<String, String>,
}

/// Everything a run may target: the Day-0 host and the nodes, in kit order.
#[derive(Clone, Debug, Default)]
pub struct Inventory {
    pub day0: Option<Target>,
    pub nodes: Vec<Target>,
    /// Nodes of the kit left out of `nodes` as no step selects them (see
    /// [`selected_nodes`]); naming one is not an error.
    pub left_out: BTreeSet<String>,
}

impl Inventory {
    /// Resolve a step's selector.
    pub(crate) fn select(&self, step: &str, t: &Targets) -> Result<Vec<Target>, ExecutorError> {
        if t.day0 {
            return self
                .day0
                .clone()
                .map(|d| vec![d])
                .ok_or_else(|| ExecutorError::Selector {
                    step: step.to_owned(),
                    message: "no Day-0 host in inventory".into(),
                });
        }
        let nodes: Vec<&Node> = self
            .nodes
            .iter()
            .map(|t| t.node.as_ref().expect("inventory nodes carry a Node"))
            .collect();
        let picked = select_nodes(step, t, &nodes, &self.left_out)?;
        Ok(picked.into_iter().map(|i| self.nodes[i].clone()).collect())
    }
}

/// Names of the `nodes` (the kit's) the steps of `spec` run on. Fails on the
/// selector errors a run would report.
pub fn selected_nodes(
    spec: &ExecutorSpec,
    nodes: &[Node],
) -> Result<BTreeSet<String>, ExecutorError> {
    let nodes: Vec<&Node> = nodes.iter().collect();
    let mut names = BTreeSet::new();
    for s in spec.steps.iter().filter(|s| !s.targets.day0) {
        let picked = select_nodes(&s.name, &s.targets, &nodes, &BTreeSet::new())?;
        names.extend(picked.into_iter().map(|i| nodes[i].name.clone()));
    }
    Ok(names)
}

/// Indexes of the `nodes` that `t` selects.
fn select_nodes(
    step: &str,
    t: &Targets,
    nodes: &[&Node],
    left_out: &BTreeSet<String>,
) -> Result<Vec<usize>, ExecutorError> {
    let err = |message: String| ExecutorError::Selector {
        step: step.to_owned(),
        message,
    };
    for name in &t.nodes {
        if !nodes.iter().any(|n| &n.name == name) && !left_out.contains(name) {
            return Err(err(format!("unknown node `{name}`")));
        }
    }
    let mut out: Vec<usize> = nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| {
            let by_role = t.roles.is_empty() || t.roles.iter().any(|r| node.has_role(*r));
            let by_name = t.nodes.is_empty() || t.nodes.contains(&node.name);
            let excluded = t.exclude_roles.iter().any(|r| node.has_role(*r));
            by_role && by_name && !excluded
        })
        .map(|(i, _)| i)
        .collect();
    if t.first {
        out.truncate(1);
    }
    if out.is_empty() && !t.optional {
        return Err(err(
            "selects no target (set `optional: true` if that is expected)".into(),
        ));
    }
    Ok(out)
}

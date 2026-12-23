// SPDX-License-Identifier: Apache-2.0
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use kiti_api::v1alpha1::{Node, Role, Targets};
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
}

impl Inventory {
    /// Resolve a step's selector.
    pub(crate) fn select(&self, step: &str, t: &Targets) -> Result<Vec<Target>, ExecutorError> {
        let err = |message: String| ExecutorError::Selector {
            step: step.to_owned(),
            message,
        };
        if t.day0 {
            return self
                .day0
                .clone()
                .map(|d| vec![d])
                .ok_or_else(|| err("no Day-0 host in inventory".into()));
        }
        for name in &t.nodes {
            if !self.nodes.iter().any(|n| &n.name == name) {
                return Err(err(format!("unknown node `{name}`")));
            }
        }
        let mut out: Vec<Target> = self
            .nodes
            .iter()
            .filter(|tg| {
                let node = tg.node.as_ref().expect("inventory nodes carry a Node");
                let by_role = t.roles.is_empty() || t.roles.iter().any(|r| node.has_role(*r));
                let by_name = t.nodes.is_empty() || t.nodes.contains(&node.name);
                let excluded = t.exclude_roles.iter().any(|r| node.has_role(*r));
                by_role && by_name && !excluded
            })
            .cloned()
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
}

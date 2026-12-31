// SPDX-License-Identifier: Apache-2.0
//! Who created a namespace: applying a `Namespace` as a member of a set
//! makes it, and everything in it, go with the set.

use crate::{
    INVENTORY_LABEL, KubeClient, KubeError, MANAGED_BY_LABEL, MANAGED_BY_VALUE, ObjectRef,
};

/// Whose a namespace is, by its labels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NamespaceOwner {
    /// It does not exist, or is being deleted: the next one is of whoever
    /// creates it.
    Nobody,
    /// A member of the inventory with this name.
    Set(String),
    /// Created by kiti, but in no set (yet).
    Kiti,
    /// It was there without kiti.
    Other,
}

impl KubeClient {
    /// Whose the namespace `name` is now.
    pub async fn namespace_owner(&self, name: &str) -> Result<NamespaceOwner, KubeError> {
        let r = ObjectRef::new("v1", "Namespace", None, name);
        let Some(ns) = self.get(&r).await? else {
            return Ok(NamespaceOwner::Nobody);
        };
        if ns.metadata.deletion_timestamp.is_some() {
            return Ok(NamespaceOwner::Nobody);
        }
        let label = |key| ns.metadata.labels.as_ref()?.get(key).map(String::as_str);
        Ok(if let Some(set) = label(INVENTORY_LABEL) {
            NamespaceOwner::Set(set.to_owned())
        } else if label(MANAGED_BY_LABEL) == Some(MANAGED_BY_VALUE) {
            NamespaceOwner::Kiti
        } else {
            NamespaceOwner::Other
        })
    }
}

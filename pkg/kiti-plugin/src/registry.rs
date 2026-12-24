// SPDX-License-Identifier: Apache-2.0

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::external::RESERVED_NAMESPACES;
use crate::{Plugin, PluginInfo, PluginOrigin, Typed, TypedPlugin};

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum RegistryError {
    #[error("plugin `{0}` is registered twice")]
    #[diagnostic(code(kiti::plugin::duplicate))]
    Duplicate(String),
    #[error("invalid plugin name `{0}`: expected `<namespace>.<name>` in lowercase")]
    #[diagnostic(code(kiti::plugin::name))]
    InvalidName(String),
    #[error("external plugin `{0}` uses a namespace reserved for built-in plugins")]
    #[diagnostic(
        code(kiti::plugin::reserved),
        help("reserved namespaces: core, day0, executor, cluster, service, os, kiti")
    )]
    Reserved(String),
}

/// Plugins by name.
#[derive(Clone, Debug, Default)]
pub struct Registry {
    plugins: BTreeMap<String, Arc<dyn Plugin>>,
}

fn valid_name(name: &str) -> bool {
    let mut parts = name.split('.');
    let ok = |p: &str| {
        p.starts_with(|c: char| c.is_ascii_lowercase())
            && p.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    };
    matches!((parts.next(), parts.next()), (Some(a), Some(b)) if ok(a) && ok(b)) && parts.all(ok)
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add `plugin`. External plugins may not use a built-in namespace,
    /// even for a name no built-in has.
    pub fn register(&mut self, plugin: Arc<dyn Plugin>) -> Result<(), RegistryError> {
        let PluginInfo { name, origin, .. } = plugin.info();
        if !valid_name(&name) {
            return Err(RegistryError::InvalidName(name));
        }
        let namespace = name.split('.').next().unwrap_or_default();
        if matches!(origin, PluginOrigin::External { .. })
            && RESERVED_NAMESPACES.contains(&namespace)
        {
            return Err(RegistryError::Reserved(name));
        }
        if self.plugins.contains_key(&name) {
            return Err(RegistryError::Duplicate(name));
        }
        self.plugins.insert(name, plugin);
        Ok(())
    }

    pub fn register_typed<P: TypedPlugin>(&mut self, plugin: P) -> Result<(), RegistryError> {
        self.register(Arc::new(Typed(plugin)))
    }

    /// Register `plugin`, replacing any plugin with the same name (used to
    /// substitute mocks in tests and dry environments).
    pub fn replace(&mut self, plugin: Arc<dyn Plugin>) {
        self.plugins.insert(plugin.info().name, plugin);
    }

    pub fn get(&self, name: &str) -> Option<&Arc<dyn Plugin>> {
        self.plugins.get(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.plugins.keys().map(String::as_str)
    }

    pub fn infos(&self) -> Vec<PluginInfo> {
        self.plugins.values().map(|p| p.info()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::Mock;

    #[test]
    fn names() {
        for ok in [
            "core.echo",
            "day0.init",
            "a.b.c",
            "k8s.apply-manifest",
            "x1.y_2",
        ] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in [
            "core",
            "Core.echo",
            ".echo",
            "core.",
            "core..x",
            "1a.b",
            "a b.c",
            "a.b!",
        ] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn duplicates_and_replace() {
        let mut r = Registry::new();
        r.register(Mock::new("t.one").into_plugin()).unwrap();
        assert!(matches!(
            r.register(Mock::new("t.one").into_plugin()),
            Err(RegistryError::Duplicate(_))
        ));
        assert!(matches!(
            r.register(Mock::new("bad").into_plugin()),
            Err(RegistryError::InvalidName(_))
        ));
        r.replace(Mock::new("t.one").into_plugin());
        assert_eq!(r.names().collect::<Vec<_>>(), ["t.one"]);
    }
}

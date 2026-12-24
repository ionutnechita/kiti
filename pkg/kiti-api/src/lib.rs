// SPDX-License-Identifier: Apache-2.0
//! kiti data models.
//!
//! Every user-facing document is versioned (`apiVersion` + `kind`). Models
//! reject unknown fields, so typos fail loudly instead of being ignored.
//! JSON Schemas are generated from these types (see `cargo xtask schema`).

pub mod v1alpha1;

pub use kiti_core::SecretRef;

/// JSON Schema for [`v1alpha1::Executor`].
pub fn executor_schema() -> schemars::Schema {
    schemars::schema_for!(v1alpha1::Executor)
}

/// JSON Schema for [`v1alpha1::ServiceCatalog`].
pub fn catalog_schema() -> schemars::Schema {
    schemars::schema_for!(v1alpha1::ServiceCatalog)
}

/// JSON Schema for [`v1alpha1::Workflow`].
pub fn workflow_schema() -> schemars::Schema {
    schemars::schema_for!(v1alpha1::Workflow)
}

/// JSON Schema for [`v1alpha1::Kit`].
pub fn kit_schema() -> schemars::Schema {
    schemars::schema_for!(v1alpha1::Kit)
}

#[cfg(test)]
mod tests {
    use super::v1alpha1::*;

    const MINIMAL: &str = "
apiVersion: kiti.dev/v1alpha1
kind: Kit
metadata: { name: dev }
spec:
  cluster: { provider: kind }
";

    #[test]
    fn minimal_kit_gets_defaults() {
        let kit: Kit = serde_norway::from_str(MINIMAL).unwrap();
        assert_eq!(kit.spec.registry.backend, RegistryBackend::Zot);
        assert_eq!(kit.spec.registry.port, 9000);
        let Cluster::Kind(k) = &kit.spec.cluster else {
            panic!("not kind")
        };
        assert_eq!((k.control_planes, k.workers), (1, 1));
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let bad = MINIMAL.replace("kind: Kit", "kind: Kit\ntypo: 1");
        assert!(serde_norway::from_str::<Kit>(&bad).is_err());
        let bad = MINIMAL.replace("provider: kind", "provider: kind, wrokers: 3");
        let err = serde_norway::from_str::<Kit>(&bad).unwrap_err().to_string();
        assert!(err.contains("wrokers"), "{err}");
    }

    #[test]
    fn unknown_provider_is_rejected() {
        let bad = MINIMAL.replace("provider: kind", "provider: rke");
        assert!(serde_norway::from_str::<Kit>(&bad).is_err());
    }

    #[test]
    fn schema_generates() {
        let s = serde_json::to_string(&super::kit_schema()).unwrap();
        assert!(s.contains("controlPlanes"));
    }
}

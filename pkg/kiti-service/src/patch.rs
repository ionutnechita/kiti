// SPDX-License-Identifier: Apache-2.0
//! Catalog `patches`: changes merged into rendered objects.

use kiti_api::v1alpha1::ObjectPatch;
use kiti_kube::DynamicObject;
use serde_json::Value;

use crate::ServiceError;

/// Merge every patch into the objects it targets. A patch that targets no
/// object is an error: the catalog no longer matches what it renders.
pub(crate) fn apply_patches(
    service: &str,
    patches: &[ObjectPatch],
    objects: &mut [DynamicObject],
) -> Result<(), ServiceError> {
    for p in patches {
        let mut hit = false;
        for o in objects.iter_mut() {
            let kind = o.types.as_ref().map(|t| t.kind.as_str());
            if kind != Some(p.kind.as_str())
                || o.metadata.name.as_deref() != Some(p.name.as_str())
                || p.namespace
                    .as_ref()
                    .is_some_and(|ns| o.metadata.namespace.as_ref() != Some(ns))
            {
                continue;
            }
            let mut v = serde_json::to_value(&*o).expect("objects serialize");
            merge(&mut v, &p.patch);
            *o = serde_json::from_value(v).map_err(|e| ServiceError::Patch {
                service: service.to_owned(),
                target: format!("{} {}", p.kind, p.name),
                message: e.to_string(),
            })?;
            hit = true;
        }
        if !hit {
            return Err(ServiceError::Patch {
                service: service.to_owned(),
                target: format!("{} {}", p.kind, p.name),
                message: "no rendered object matches".into(),
            });
        }
    }
    Ok(())
}

/// Maps merge deeply; lists whose items are all maps with a string `name`
/// (on both sides) merge item by item on `name`, new items appended;
/// anything else is replaced.
pub(crate) fn merge(base: &mut Value, patch: &Value) {
    fn named(list: &[Value]) -> bool {
        list.iter()
            .all(|i| i.get("name").is_some_and(Value::is_string))
    }
    match (base, patch) {
        (Value::Object(b), Value::Object(p)) => {
            for (k, v) in p {
                match b.get_mut(k) {
                    Some(slot) => merge(slot, v),
                    None => {
                        b.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (Value::Array(b), Value::Array(p)) if !p.is_empty() && named(b) && named(p) => {
            for item in p {
                match b.iter_mut().find(|x| x["name"] == item["name"]) {
                    Some(slot) => merge(slot, item),
                    None => b.push(item.clone()),
                }
            }
        }
        (b, p) => *b = p.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn obj(v: Value) -> DynamicObject {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn merges_containers_and_env_by_name() {
        let mut objects = vec![
            obj(json!({
                "apiVersion": "apps/v1", "kind": "Deployment",
                "metadata": {"name": "op", "namespace": "ns"},
                "spec": {"template": {"spec": {"containers": [
                    {"name": "op", "image": "r/op:v1", "args": ["-v", "2"],
                     "env": [{"name": "A", "value": "1"}, {"name": "B", "valueFrom": {"x": 1}}]},
                    {"name": "side", "image": "r/side:v1"},
                ]}}},
            })),
            obj(json!({"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": "op"}})),
        ];
        let patches: Vec<ObjectPatch> = serde_json::from_value(json!([{
            "kind": "Deployment", "name": "op",
            "patch": {"spec": {"template": {"spec": {"containers": [
                {"name": "op", "image": "r/op:v1@sha256:1", "args": ["-v", "4"],
                 "env": [{"name": "A", "value": "pinned"}, {"name": "C", "value": "3"}]},
            ]}}}},
        }]))
        .unwrap();
        apply_patches("svc", &patches, &mut objects).unwrap();
        let d = serde_json::to_value(&objects[0]).unwrap();
        let c = &d["spec"]["template"]["spec"]["containers"];
        assert_eq!(c[0]["image"], "r/op:v1@sha256:1");
        assert_eq!(c[0]["args"], json!(["-v", "4"]));
        assert_eq!(
            c[0]["env"],
            json!([
                {"name": "A", "value": "pinned"},
                {"name": "B", "valueFrom": {"x": 1}},
                {"name": "C", "value": "3"},
            ])
        );
        assert_eq!(c[1]["image"], "r/side:v1");
        assert!(
            serde_json::to_value(&objects[1])
                .unwrap()
                .get("spec")
                .is_none()
        );
    }

    #[test]
    fn a_patch_must_match() {
        let mut objects = vec![obj(json!({
            "apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": "a", "namespace": "x"},
        }))];
        let patches: Vec<ObjectPatch> = serde_json::from_value(json!([
            {"kind": "ConfigMap", "name": "a", "namespace": "y", "patch": {"data": {}}},
        ]))
        .unwrap();
        assert!(matches!(
            apply_patches("svc", &patches, &mut objects),
            Err(ServiceError::Patch { .. })
        ));
    }
}

// SPDX-License-Identifier: Apache-2.0
//! Finding the container images a set of manifests runs.

use std::collections::BTreeSet;

use serde_json::Value;

/// Every `image` of every container, init container and ephemeral
/// container anywhere in `objects` (pods, pod templates, CRDs embedding
/// pod specs), sorted and de-duplicated.
pub fn images_in<'a>(objects: impl IntoIterator<Item = &'a Value>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for o in objects {
        walk(o, &mut out);
    }
    out
}

fn walk(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::Object(map) => {
            for (k, child) in map {
                if matches!(
                    k.as_str(),
                    "containers" | "initContainers" | "ephemeralContainers"
                ) && let Value::Array(list) = child
                {
                    for c in list {
                        if let Some(Value::String(img)) = c.get("image")
                            && !img.trim().is_empty()
                        {
                            out.insert(img.trim().to_owned());
                        }
                    }
                }
                walk(child, out);
            }
        }
        Value::Array(list) => list.iter().for_each(|c| walk(c, out)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_images_in_pods_templates_and_jobs() {
        let objs = [
            json!({"kind": "Deployment", "spec": {"template": {"spec": {
                "initContainers": [{"name": "i", "image": "busybox:1.37"}],
                "containers": [{"name": "a", "image": "nginx:1.29"}, {"name": "b", "image": "nginx:1.29"}],
            }}}}),
            json!({"kind": "CronJob", "spec": {"jobTemplate": {"spec": {"template": {"spec": {
                "containers": [{"name": "c", "image": " registry.k8s.io/x@sha256:ab "}],
            }}}}}}),
            json!({"kind": "ConfigMap", "data": {"image": "not-a-container"}}),
        ];
        let found: Vec<_> = images_in(&objs).into_iter().collect();
        assert_eq!(
            found,
            ["busybox:1.37", "nginx:1.29", "registry.k8s.io/x@sha256:ab"]
        );
    }
}

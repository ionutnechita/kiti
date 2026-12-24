// SPDX-License-Identifier: Apache-2.0
//! Readiness of the workload cluster from the management cluster's view
//! (pure, on object JSON).

use std::collections::BTreeSet;

use serde_json::Value;

/// After this many failed attempts a host's error is reported as final.
const HOST_ERROR_LIMIT: u64 = 5;

/// What is still pending, or a failure that will not resolve by waiting.
#[derive(Debug, PartialEq, Eq)]
pub enum Progress {
    Done,
    Pending(Vec<String>),
    Failed { object: String, reason: String },
}

fn name(o: &Value) -> &str {
    o.pointer("/metadata/name")
        .and_then(Value::as_str)
        .unwrap_or("?")
}

fn condition<'a>(o: &'a Value, type_: &str) -> Option<&'a Value> {
    o.pointer("/status/conditions")?
        .as_array()?
        .iter()
        .find(|c| c["type"] == type_)
}

fn condition_text(c: &Value) -> String {
    let field = |k: &str| c[k].as_str().filter(|s| !s.is_empty());
    match (field("reason"), field("message")) {
        (Some(r), Some(m)) => format!("{r}: {m}"),
        (Some(s), None) | (None, Some(s)) => s.to_owned(),
        (None, None) => "not ready".to_owned(),
    }
}

/// A host's state, and its error if it has one.
fn host_state(h: &Value) -> (String, Option<(u64, String)>) {
    let state = h
        .pointer("/status/provisioning/state")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("new")
        .to_owned();
    let msg = h
        .pointer("/status/errorMessage")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let error = msg.map(|m| {
        let kind = h
            .pointer("/status/errorType")
            .and_then(Value::as_str)
            .unwrap_or("error");
        let count = h
            .pointer("/status/errorCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        (count, format!("{kind}: {m}"))
    });
    (state, error)
}

/// Every host in `hosts` provisioned, `expected` Machines exist, each
/// `Running` with a Node and `Ready`.
pub fn machines(hosts: &[Value], machines: &[Value], expected: usize) -> Progress {
    let mut pending = Vec::new();
    for h in hosts {
        let (state, error) = host_state(h);
        if let Some((count, msg)) = error {
            if count >= HOST_ERROR_LIMIT {
                return Progress::Failed {
                    object: format!("BareMetalHost {}", name(h)),
                    reason: format!("{msg} (after {count} attempts)"),
                };
            }
            pending.push(format!("BareMetalHost {}: {state}, {msg}", name(h)));
        } else if state != "provisioned" {
            pending.push(format!("BareMetalHost {}: {state}", name(h)));
        }
    }
    if machines.len() != expected {
        pending.push(format!("{} of {expected} Machines exist", machines.len()));
    }
    for m in machines {
        let phase = m
            .pointer("/status/phase")
            .and_then(Value::as_str)
            .unwrap_or("Pending");
        let what = format!("Machine {}", name(m));
        if phase == "Failed" {
            let reason =
                condition(m, "Ready").map_or_else(|| "phase Failed".to_owned(), condition_text);
            return Progress::Failed {
                object: what,
                reason,
            };
        }
        let ready = condition(m, "Ready").is_some_and(|c| c["status"] == "True");
        let node = m.pointer("/status/nodeRef/name").and_then(Value::as_str);
        if phase != "Running" || !ready || node.is_none() {
            let why = condition(m, "Ready")
                .map_or_else(|| "no Ready condition".to_owned(), condition_text);
            pending.push(format!("{what}: {phase}, {why}"));
        }
    }
    if pending.is_empty() {
        Progress::Done
    } else {
        Progress::Pending(pending)
    }
}

/// Every name in `expected` is a workload Node that is `Ready`.
pub fn nodes(nodes: &[Value], expected: &BTreeSet<String>) -> Progress {
    let mut pending = Vec::new();
    for want in expected {
        match nodes.iter().find(|n| name(n) == want) {
            None => pending.push(format!("Node {want}: not registered")),
            Some(n) => match condition(n, "Ready") {
                Some(c) if c["status"] == "True" => {}
                Some(c) => pending.push(format!("Node {want}: {}", condition_text(c))),
                None => pending.push(format!("Node {want}: no Ready condition")),
            },
        }
    }
    if pending.is_empty() {
        Progress::Done
    } else {
        Progress::Pending(pending)
    }
}

/// The Machine a host is consumed by: its `consumerRef` names the
/// `Metal3Machine`, whose owner is the `Machine`.
pub fn metal3_machine_of(host: &Value) -> Option<&str> {
    let r = host.pointer("/spec/consumerRef")?;
    (r["kind"] == "Metal3Machine").then(|| r["name"].as_str())?
}

pub fn machine_owner(metal3_machine: &Value) -> Option<&str> {
    metal3_machine
        .pointer("/metadata/ownerReferences")?
        .as_array()?
        .iter()
        .find(|o| o["kind"] == "Machine")?
        .get("name")?
        .as_str()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn host(name: &str, state: &str) -> Value {
        json!({"metadata": {"name": name}, "status": {"provisioning": {"state": state}}})
    }

    fn machine(name: &str, phase: &str, ready: bool) -> Value {
        json!({"metadata": {"name": name}, "status": {
            "phase": phase,
            "nodeRef": {"name": name},
            "conditions": [{"type": "Ready", "status": if ready {"True"} else {"False"}, "reason": "NotReady", "message": "Node starting"}],
        }})
    }

    #[test]
    fn all_must_be_ready() {
        let hosts = [host("a", "provisioned"), host("b", "provisioned")];
        let ms = [machine("a", "Running", true), machine("b", "Running", true)];
        assert_eq!(machines(&hosts, &ms, 2), Progress::Done);
        // One of two is not enough.
        let Progress::Pending(p) = machines(&hosts, &ms[..1], 2) else {
            panic!()
        };
        assert_eq!(p, ["1 of 2 Machines exist"]);
        let Progress::Pending(p) = machines(
            &[host("a", "provisioning"), hosts[1].clone()],
            &[ms[0].clone(), machine("b", "Provisioned", false)],
            2,
        ) else {
            panic!()
        };
        assert_eq!(
            p,
            [
                "BareMetalHost a: provisioning",
                "Machine b: Provisioned, NotReady: Node starting"
            ]
        );
    }

    #[test]
    fn host_errors_surface_then_fail() {
        let mut h = host("a", "inspecting");
        h["status"]["errorMessage"] = json!("BMC unreachable");
        h["status"]["errorType"] = json!("inspection error");
        h["status"]["errorCount"] = json!(1);
        let Progress::Pending(p) = machines(std::slice::from_ref(&h), &[], 0) else {
            panic!()
        };
        assert_eq!(
            p,
            ["BareMetalHost a: inspecting, inspection error: BMC unreachable"]
        );
        h["status"]["errorCount"] = json!(5);
        assert_eq!(
            machines(&[h], &[], 0),
            Progress::Failed {
                object: "BareMetalHost a".into(),
                reason: "inspection error: BMC unreachable (after 5 attempts)".into()
            }
        );
        assert!(matches!(
            machines(&[], &[machine("m", "Failed", false)], 1),
            Progress::Failed { .. }
        ));
    }

    #[test]
    fn nodes_by_name() {
        let ready = json!({"metadata": {"name": "a"}, "status": {"conditions": [{"type": "Ready", "status": "True"}]}});
        let want: BTreeSet<String> = ["a".to_owned(), "b".to_owned()].into();
        assert_eq!(
            nodes(std::slice::from_ref(&ready), &want),
            Progress::Pending(vec!["Node b: not registered".into()])
        );
        assert_eq!(nodes(&[ready], &["a".to_owned()].into()), Progress::Done);
    }

    #[test]
    fn consumer_chain() {
        let h = json!({"spec": {"consumerRef": {"kind": "Metal3Machine", "name": "m3m-1"}}});
        assert_eq!(metal3_machine_of(&h), Some("m3m-1"));
        assert_eq!(metal3_machine_of(&json!({"spec": {}})), None);
        let m3m = json!({"metadata": {"ownerReferences": [{"kind": "Other", "name": "x"}, {"kind": "Machine", "name": "m-1"}]}});
        assert_eq!(machine_owner(&m3m), Some("m-1"));
    }
}

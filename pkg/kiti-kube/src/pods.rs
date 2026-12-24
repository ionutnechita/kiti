// SPDX-License-Identifier: Apache-2.0
//! Pod log tails for error reports.

use k8s_openapi::api::core::v1::Pod;
use kube::{
    Api,
    api::{ListParams, LogParams},
};

use crate::{KubeClient, KubeError};

/// The last log lines of one container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerLogs {
    /// Pod name.
    pub pod: String,
    /// Container name.
    pub container: String,
    /// Log text, or the reason it could not be read.
    pub text: String,
}

impl KubeClient {
    /// Last `lines` log lines of a pod's container (`None`: the pod's only/default container).
    pub async fn pod_logs_tail(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
        lines: u32,
    ) -> Result<String, KubeError> {
        let api: Api<Pod> = Api::namespaced(self.client().clone(), namespace);
        let params = LogParams {
            container: container.map(str::to_owned),
            tail_lines: Some(i64::from(lines)),
            ..LogParams::default()
        };
        api.logs(pod, &params)
            .await
            .map_err(|e| KubeError::api("logs", format!("Pod {namespace}/{pod}"), e))
    }

    /// Log tails of every container of the pods matching `label_selector`
    /// (at most `max_pods`), for attaching to error reports. Containers whose
    /// logs cannot be read get the error text instead.
    pub async fn logs_tail_for_selector(
        &self,
        namespace: &str,
        label_selector: &str,
        lines: u32,
        max_pods: usize,
    ) -> Result<Vec<ContainerLogs>, KubeError> {
        let api: Api<Pod> = Api::namespaced(self.client().clone(), namespace);
        let pods = api
            .list(&ListParams::default().labels(label_selector))
            .await
            .map_err(|e| {
                KubeError::api("list", format!("Pods {namespace} -l {label_selector}"), e)
            })?;
        let mut out = Vec::new();
        for pod in pods.items.into_iter().take(max_pods) {
            let name = pod.metadata.name.clone().unwrap_or_default();
            let containers = pod
                .spec
                .map(|s| s.containers.into_iter().map(|c| c.name).collect::<Vec<_>>())
                .unwrap_or_default();
            for container in containers {
                let text = match self
                    .pod_logs_tail(namespace, &name, Some(&container), lines)
                    .await
                {
                    Ok(t) => t,
                    Err(e) => format!("<logs unavailable: {}>", e_source(&e)),
                };
                out.push(ContainerLogs {
                    pod: name.clone(),
                    container,
                    text,
                });
            }
        }
        Ok(out)
    }
}

fn e_source(e: &KubeError) -> String {
    match e {
        KubeError::Api { source, .. } => source.to_string(),
        other => other.to_string(),
    }
}

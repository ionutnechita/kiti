// SPDX-License-Identifier: Apache-2.0
//! Executor specs run for a kit: the template context they see, image
//! pushes into the Day-0 registry, and catalog services' executor steps.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kiti_api::v1alpha1::RegistryBackend;
use kiti_config::LoadedKit;
use kiti_core::Workspace;
use kiti_day0::{Day0State, RegistryAccess};
use kiti_executor::{ImageExporter, ImagePusher, RunOptions, Runner};
use kiti_nodes::UnknownHosts;
use serde_json::{Map, Value, json};

use crate::ServiceError;

/// Template names every executor spec run for `loaded` sees: `kit` (the
/// merged kit; secrets as references), `host.address`, `registry.host`,
/// `registry.port`, `registry.caFile` and `workspace`. Missing facts
/// (before `kiti init`) are `null`. Never resolves a secret.
pub fn executor_context(loaded: &LoadedKit) -> Map<String, Value> {
    let ws = Workspace::new(&loaded.base_dir);
    let spec = &loaded.kit.spec;
    let state = Day0State::load(&ws.run_dir()).ok().flatten();
    let address = state.as_ref().map(|s| s.host_address).or(spec.host.address);
    let reg_host = state.as_ref().map(|s| s.registry.clone()).or_else(|| {
        spec.registry.url.as_ref().and_then(|u| {
            let h = u.host_str()?;
            Some(match u.port_or_known_default() {
                Some(p) => format!("{h}:{p}"),
                None => h.to_owned(),
            })
        })
    });
    let (host, port) = match reg_host.as_deref().and_then(split_host_port) {
        Some((h, p)) => (Value::from(h), Value::from(p)),
        None => (reg_host.map_or(Value::Null, Value::from), Value::Null),
    };
    let ca_file = if spec.registry.backend == RegistryBackend::External {
        spec.registry
            .ca_file
            .as_ref()
            .map(|p| loaded.base_dir.join(p))
    } else {
        Some(ws.pki_dir().join(kiti_pki::CA_DIR).join(kiti_pki::CA_CERT)).filter(|p| p.exists())
    };
    let mut m = Map::new();
    m.insert(
        "kit".into(),
        serde_json::to_value(&loaded.kit).expect("kit serializes"),
    );
    m.insert(
        "host".into(),
        json!({ "address": address.map(|a| a.to_string()) }),
    );
    m.insert(
        "registry".into(),
        json!({
            "host": host,
            "port": port,
            "caFile": ca_file.map(|p| p.display().to_string()),
        }),
    );
    m.insert(
        "workspace".into(),
        Value::from(loaded.base_dir.display().to_string()),
    );
    m
}

/// `host:port` (`[v6]:port`) split; `None` without a port.
fn split_host_port(s: &str) -> Option<(String, u16)> {
    let (h, p) = s.rsplit_once(':')?;
    if h.contains(':') && !h.starts_with('[') {
        return None;
    }
    Some((
        h.trim_start_matches('[').trim_end_matches(']').to_owned(),
        p.parse().ok()?,
    ))
}

/// A pusher for `pushImage` commands into the kit's registry; `None`
/// before `kiti init` (read-only: never creates a password).
/// Reads `pushImage` `localImage`s from the Day-0 host's Docker or
/// Podman, staging archives in the workspace cache.
pub fn image_exporter(loaded: &LoadedKit) -> ImageExporter {
    ImageExporter::local_runtime(Workspace::new(&loaded.base_dir).cache_dir())
}

pub fn image_pusher(loaded: &LoadedKit) -> Result<Option<ImagePusher>, ServiceError> {
    let Some(access) = kiti_day0::existing_registry_access(loaded)? else {
        return Ok(None);
    };
    let access = Arc::new(access);
    let scratch = Workspace::new(&loaded.base_dir).cache_dir();
    Ok(Some(ImagePusher(Arc::new(move |data, image| {
        let (access, scratch) = (access.clone(), scratch.clone());
        Box::pin(async move { push_archive(&access, data, &image, &scratch).await })
    }))))
}

async fn push_archive(
    access: &RegistryAccess,
    data: Vec<u8>,
    image: &str,
    scratch: &Path,
) -> Result<String, String> {
    let dst = kiti_oci::Reference::parse(&format!("{}/{image}", access.host))
        .map_err(|e| format!("image `{image}`: {e}"))?;
    if dst.tag().is_none() || dst.digest().is_some() {
        return Err(format!("image `{image}` needs a tag and no digest"));
    }
    std::fs::create_dir_all(scratch).map_err(|e| format!("{}: {e}", scratch.display()))?;
    let dir = tempfile::Builder::new()
        .prefix("kiti-push-")
        .tempdir_in(scratch)
        .map_err(|e| format!("{}: {e}", scratch.display()))?;
    let file = dir.path().join("image.tar");
    tokio::fs::write(&file, &data)
        .await
        .map_err(|e| format!("{}: {e}", file.display()))?;
    drop(data);
    let archive = kiti_oci::ImageArchive::open(&file, dir.path())
        .await
        .map_err(|e| e.to_string())?;
    let [img] = archive.images() else {
        return Err(format!(
            "the archive holds {} images; `pushImage` takes exactly one",
            archive.images().len()
        ));
    };
    let client = kiti_day0::oci_client(access).map_err(|e| e.to_string())?;
    let r = client
        .push_archive_image(&archive, img, &dst)
        .await
        .map_err(|e| e.to_string())?;
    Ok(match r.digest {
        Some(d) => format!("{dst}@{d}"),
        None => dst.to_string(),
    })
}

/// Which executor spec of a catalog service runs.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Stage {
    /// With how unknown SSH host keys are treated: it can be the first to
    /// connect to a node.
    Build(UnknownHosts),
    Deploy,
    Remove,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Self::Build(_) => "build",
            Self::Deploy => "deploy",
            Self::Remove => "remove",
        }
    }
}

/// Run `spec` (relative to `catalog_dir`) for `service` with `vars`.
/// Later stages take known host keys only: nodes were recorded when the
/// cluster was built.
pub(crate) async fn run_service_spec(
    loaded: &LoadedKit,
    service: &str,
    stage: Stage,
    catalog_dir: Option<&Path>,
    spec: &Path,
    vars: BTreeMap<String, Value>,
) -> Result<(), ServiceError> {
    let fail = |message: String| ServiceError::Executor {
        service: service.to_owned(),
        stage: stage.name(),
        message,
    };
    let path: PathBuf = match catalog_dir {
        Some(d) => d.join(spec),
        None => spec.to_owned(),
    };
    let (exec, dir) = kiti_executor::load_spec(&path).map_err(|e| fail(e.to_string()))?;
    let unknown = match stage {
        Stage::Build(unknown) => unknown,
        Stage::Deploy | Stage::Remove => UnknownHosts::Reject,
    };
    // The others may not exist yet: `build` can run before the cluster does.
    let selected = kiti_executor::selected_nodes(&exec.spec, &loaded.kit.spec.nodes)
        .map_err(|e| fail(e.to_string()))?;
    let inventory = kiti_nodes::connect_only(loaded, unknown, &selected)
        .await
        .map_err(|e| fail(e.to_string()))?;
    let opts = RunOptions {
        vars,
        globals: executor_context(loaded),
        pusher: image_pusher(loaded)?,
        exporter: Some(image_exporter(loaded)),
        base_dir: dir,
        dry_run: false,
    };
    tracing::info!(service, stage = stage.name(), spec = %path.display(), "executor");
    let report = Runner::new(Arc::new(kiti_template::Engine::new()))
        .run(&exec.spec, &inventory, &opts)
        .await
        .map_err(|e| fail(e.to_string()))?;
    if !report.success() {
        return Err(fail(format!(
            "spec `{}` failed:\n{report}",
            exec.metadata.name
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_registry_hosts() {
        assert_eq!(
            split_host_port("10.0.0.1:9601"),
            Some(("10.0.0.1".into(), 9601))
        );
        assert_eq!(
            split_host_port("[fd00::1]:443"),
            Some(("fd00::1".into(), 443))
        );
        assert_eq!(split_host_port("fd00::1"), None);
        assert_eq!(split_host_port("reg.example"), None);
    }

    #[test]
    fn context_has_kit_facts_and_no_secret_values() {
        let d = tempfile::tempdir().unwrap();
        let kit: kiti_api::v1alpha1::Kit = serde_json::from_value(json!({
            "apiVersion": kiti_api::v1alpha1::API_VERSION, "kind": "Kit", "metadata": {"name": "t"},
            "spec": {
                "cluster": {"provider": "kind"},
                "host": {"address": "10.1.2.3"},
                "registry": {"password": {"value": "hunter2"}},
            }
        }))
        .unwrap();
        let loaded = LoadedKit {
            kit,
            base_dir: d.path().to_owned(),
            sources: Vec::new(),
        };
        let c = executor_context(&loaded);
        assert_eq!(c["host"]["address"], "10.1.2.3");
        assert_eq!(c["kit"]["metadata"]["name"], "t");
        assert_eq!(c["workspace"], d.path().display().to_string());
        assert!(c["registry"]["caFile"].is_null());
        assert!(!Value::Object(c).to_string().contains("hunter2"));
    }
}

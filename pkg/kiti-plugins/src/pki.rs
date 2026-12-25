// SPDX-License-Identifier: Apache-2.0
//! Workspace certificates: listing and rotation (`kiti pki`, `pki.list`,
//! `pki.rotate`).

use async_trait::async_trait;
use kiti_api::v1alpha1::RegistryBackend;
use kiti_config::LoadedKit;
use kiti_core::Workspace;
use kiti_pki::{Generation, Pki};
use kiti_plugin::{PluginContext, PluginError, TypedPlugin};
use schemars::JsonSchema;
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};

use crate::OpsError;

/// One certificate of the workspace store.
#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CertRow {
    pub name: String,
    /// `current`, or `previous` during a rotation.
    pub generation: &'static str,
    pub path: std::path::PathBuf,
    pub subject: String,
    pub issuer: String,
    /// `current` or `previous` CA of the store; `null` for the CAs.
    pub signed_by: Option<&'static str>,
    pub not_after: String,
    pub sans: Vec<String>,
    pub is_ca: bool,
    pub path_len: Option<u32>,
    pub spki_sha256: String,
}

/// What [`rotate`] did and what is left to do.
#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RotateReport {
    /// `leaves`, `ca` or `finish`.
    pub action: &'static str,
    pub ca_spki_sha256: Option<String>,
    /// Whether a rotation is in progress (the previous generation is kept
    /// and its CA trusted).
    pub rotating: bool,
    /// Bundles reissued by this command.
    pub reissued: Vec<String>,
    /// Bundles reissued when what uses them is next deployed.
    pub pending: Vec<String>,
    pub registry_restarted: bool,
    pub next_steps: Vec<String>,
}

/// Which rotation step [`rotate`] takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RotateAction {
    /// Reissue every leaf from the current CA.
    #[default]
    Leaves,
    /// Replace the CA: with the kit's `spec.host.pki.ca` when set, else a
    /// newly generated one.
    Ca,
    /// End the rotation: drop the previous generation.
    Finish,
}

fn generation(g: Generation) -> &'static str {
    match g {
        Generation::Current => "current",
        Generation::Previous => "previous",
    }
}

/// The command that redeploys what uses bundle `name`.
fn redeploy_hint(name: &str) -> String {
    let how = match name {
        "registry" => "`kiti init`",
        kiti_service::ISSUER_BUNDLE => "`kiti service deploy`",
        "ironic" => "`kiti os provision` / `kiti cluster build`",
        _ => "the command that deploys it",
    };
    format!("`{name}` is reissued by {how}")
}

/// Every certificate of the kit's workspace store.
pub fn list(loaded: &LoadedKit) -> Result<Vec<CertRow>, OpsError> {
    let pki = Pki::for_workspace(&Workspace::new(&loaded.base_dir));
    Ok(pki
        .list()?
        .into_iter()
        .map(|c| CertRow {
            name: c.name,
            generation: generation(c.generation),
            path: c.path,
            subject: c.info.subject,
            issuer: c.info.issuer,
            signed_by: c.signed_by.map(generation),
            not_after: c.info.not_after.to_string(),
            sans: c.info.sans,
            is_ca: c.info.is_ca,
            path_len: c.info.path_len,
            spki_sha256: c.info.spki_sha256,
        })
        .collect())
}

/// Take one rotation step. Nothing is deleted before
/// [`RotateAction::Finish`]; `force` lets it finish while certificates still
/// need the previous CA.
pub async fn rotate(
    loaded: &LoadedKit,
    action: RotateAction,
    force: bool,
) -> Result<RotateReport, OpsError> {
    let pki = Pki::for_workspace(&Workspace::new(&loaded.base_dir));
    if pki.load_ca()?.is_none() {
        return Err(OpsError::NoCa);
    }
    if action == RotateAction::Finish {
        let had = pki.finish_rotation(force)?;
        return Ok(RotateReport {
            action: "finish",
            ca_spki_sha256: pki.load_ca()?.map(|c| c.spki_sha256()).transpose()?,
            rotating: false,
            reissued: Vec::new(),
            pending: Vec::new(),
            registry_restarted: false,
            next_steps: if had {
                vec!["run `kiti cluster build` so nodes drop the previous CA".into()]
            } else {
                vec!["no rotation was in progress".into()]
            },
        });
    }
    let ca = action == RotateAction::Ca;
    let mut next = Vec::new();
    let bundles = if ca {
        let import = match &loaded.kit.spec.host.pki.ca {
            Some(pair) => Some(kiti_day0::read_pair(loaded, pair)?),
            None => None,
        };
        let import = import
            .as_ref()
            .map(|(c, k)| (c.as_str(), k.expose_secret()));
        pki.rotate_ca_to(&kiti_day0::ca_options(loaded), import)?;
        next.push(
            "first run `kiti cluster build` so every node trusts the new CA \
             (the previous one stays trusted meanwhile)"
                .into(),
        );
        pki.pending()?
    } else {
        pki.rotate_leaves()?
    };
    // With a new CA the registry waits for `kiti init`: nodes must trust
    // the new CA (`kiti cluster build`) first.
    let restart = !ca && loaded.kit.spec.registry.backend != RegistryBackend::External;
    if restart {
        kiti_day0::init(loaded, &kiti_day0::InitOptions::default()).await?;
    }
    let pending = pki.pending()?;
    next.extend(pending.iter().map(|n| redeploy_hint(n)));
    next.push("then `kiti pki rotate --finish`".into());
    Ok(RotateReport {
        action: if ca { "ca" } else { "leaves" },
        ca_spki_sha256: pki.load_ca()?.map(|c| c.spki_sha256()).transpose()?,
        rotating: pki.rotating(),
        reissued: bundles
            .into_iter()
            .filter(|b| !pending.contains(b))
            .collect(),
        pending,
        registry_restarted: restart,
        next_steps: next,
    })
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListInput {}

#[derive(Debug)]
pub(crate) struct List;

#[async_trait]
impl TypedPlugin for List {
    type Input = ListInput;
    type Output = Vec<CertRow>;
    const NAME: &'static str = "pki.list";
    const DESCRIPTION: &'static str =
        "List the workspace CA and certificates with expiry and signer.";
    const REUSABLE: bool = false;

    async fn run(&self, ctx: &PluginContext, _: ListInput) -> Result<Vec<CertRow>, PluginError> {
        list(ctx.require_kit()?)
            .map_err(|e| PluginError::fatal("listing certificates").with_source(e))
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RotateInput {
    /// `leaves` (default), `ca` or `finish`.
    #[serde(default)]
    action: RotateAction,
    /// With `finish`: even when certificates still need the previous CA.
    #[serde(default)]
    force: bool,
}

#[derive(Debug)]
pub(crate) struct Rotate;

#[async_trait]
impl TypedPlugin for Rotate {
    type Input = RotateInput;
    type Output = RotateReport;
    const NAME: &'static str = "pki.rotate";
    const DESCRIPTION: &'static str =
        "Take one certificate rotation step: reissue leaves, replace the CA, or finish.";
    const REUSABLE: bool = false;

    async fn run(&self, ctx: &PluginContext, i: RotateInput) -> Result<RotateReport, PluginError> {
        if i.force && i.action != RotateAction::Finish {
            return Err(PluginError::invalid_input(
                "force: only with `action: finish`",
            ));
        }
        rotate(ctx.require_kit()?, i.action, i.force)
            .await
            .map_err(|e| PluginError::fatal("rotating certificates").with_source(e))
    }
}

// SPDX-License-Identifier: Apache-2.0
//! `core.*` plugins.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use kiti_artifact::{ArtifactError, Cache, Digest, Downloader, DownloaderOptions, ExtractOptions};
use kiti_core::redact::redact_owned;
use kiti_exec::{Cmd, Local, Transport};
use kiti_plugin::{PluginContext, PluginError, TypedPlugin};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug)]
pub(crate) struct Echo;

#[async_trait]
impl TypedPlugin for Echo {
    type Input = Value;
    type Output = Value;
    const NAME: &'static str = "core.echo";
    const DESCRIPTION: &'static str = "Return the input unchanged.";

    async fn run(&self, _: &PluginContext, input: Value) -> Result<Value, PluginError> {
        Ok(input)
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AssertInput {
    /// Must be `true`; usually a single `{{ expression }}`.
    that: bool,
    /// Shown when the assertion fails.
    #[serde(default)]
    message: Option<String>,
}

#[derive(Debug)]
pub(crate) struct Assert;

#[async_trait]
impl TypedPlugin for Assert {
    type Input = AssertInput;
    type Output = BTreeMap<String, Value>;
    const NAME: &'static str = "core.assert";
    const DESCRIPTION: &'static str = "Fail unless `that` is true.";
    const REUSABLE: bool = false;

    async fn run(&self, _: &PluginContext, i: AssertInput) -> Result<Self::Output, PluginError> {
        if i.that {
            Ok(BTreeMap::new())
        } else {
            Err(PluginError::fatal(
                i.message.unwrap_or_else(|| "assertion failed".into()),
            ))
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ExecInput {
    /// Program and arguments; no shell is involved.
    argv: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    stdin: Option<String>,
    /// Through `sudo -n`.
    #[serde(default)]
    sudo: bool,
    /// Seconds.
    #[serde(default)]
    timeout: Option<u64>,
    /// Report a non-zero exit in the output instead of failing.
    #[serde(default)]
    allow_failure: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct ExecOutput {
    /// Exit code; absent when killed by a signal.
    code: Option<i32>,
    /// Standard output, secrets redacted (resolved secrets and
    /// secret-shaped text such as private keys and `password=` pairs).
    stdout: String,
    /// Standard error, redacted like `stdout`.
    stderr: String,
}

#[derive(Debug)]
pub(crate) struct Exec;

#[async_trait]
impl TypedPlugin for Exec {
    type Input = ExecInput;
    type Output = ExecOutput;
    const NAME: &'static str = "core.exec";
    const DESCRIPTION: &'static str = "Run a command on the Day-0 host.";

    async fn run(&self, ctx: &PluginContext, i: ExecInput) -> Result<ExecOutput, PluginError> {
        if i.argv.is_empty() {
            return Err(PluginError::invalid_input("argv: must not be empty"));
        }
        let mut cmd = Cmd::new(i.argv).sudo(i.sudo);
        for (k, v) in i.env {
            cmd = cmd.env(k, v);
        }
        if let Some(s) = i.stdin {
            cmd = cmd.stdin(s);
        }
        if let Some(t) = i.timeout {
            cmd = cmd.timeout(Duration::from_secs(t));
        }
        let local = Local::new(ctx.step.clone());
        let out = if i.allow_failure {
            local.exec(&cmd).await
        } else {
            local.run(&cmd).await
        }
        .map_err(|e| PluginError::fatal("command failed").with_source(e))?;
        Ok(ExecOutput {
            code: out.code,
            stdout: redact_owned(String::from_utf8_lossy(&out.stdout).into_owned()),
            stderr: redact_owned(String::from_utf8_lossy(&out.stderr).into_owned()),
        })
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct DownloadInput {
    /// `https://`, `http://` or `file://` URL.
    url: url::Url,
    /// Expected digest, `sha256:<hex>` or `sha512:<hex>`.
    digest: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct DownloadOutput {
    /// Location in the workspace cache.
    path: PathBuf,
    digest: String,
}

#[derive(Debug)]
pub(crate) struct Download;

fn artifact_error(e: ArtifactError) -> PluginError {
    let retry = matches!(
        e,
        ArtifactError::Transport { .. }
            | ArtifactError::HttpStatus { .. }
            | ArtifactError::Deadline { .. }
    );
    let err = if retry {
        PluginError::retryable("download failed")
    } else {
        PluginError::fatal("artifact error")
    };
    err.with_source(e)
}

#[async_trait]
impl TypedPlugin for Download {
    type Input = DownloadInput;
    type Output = DownloadOutput;
    const NAME: &'static str = "core.download";
    const DESCRIPTION: &'static str =
        "Fetch a file into the workspace cache, verified against a digest.";

    async fn run(
        &self,
        ctx: &PluginContext,
        i: DownloadInput,
    ) -> Result<DownloadOutput, PluginError> {
        let digest: Digest = i
            .digest
            .parse()
            .map_err(|e: ArtifactError| PluginError::invalid_input(format!("digest: {e}")))?;
        // The kit's `spec.host.proxy` applies; without a kit, the
        // environment's proxy.
        let opts = match &ctx.kit {
            Some(k) => kiti_day0::download_options(&k.kit, &k.base_dir)
                .map_err(|e| PluginError::fatal("download options").with_source(e))?,
            None => DownloaderOptions::default(),
        };
        let downloader = Downloader::new(opts).map_err(artifact_error)?;
        let cache = Cache::new(ctx.workspace.cache_dir());
        let path = cache
            .get_or_fetch(&downloader, &i.url, &digest)
            .await
            .map_err(artifact_error)?;
        Ok(DownloadOutput {
            path,
            digest: digest.to_string(),
        })
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ExtractInput {
    /// The archive (tar, optionally gzip-compressed).
    archive: PathBuf,
    /// Destination directory; relative paths are inside the workspace.
    dest: PathBuf,
    #[serde(default)]
    strip_components: usize,
    /// Allow links that stay inside `dest`.
    #[serde(default)]
    allow_links: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct ExtractOutput {
    dir: PathBuf,
    /// Number of entries written.
    entries: usize,
}

#[derive(Debug)]
pub(crate) struct Extract;

#[async_trait]
impl TypedPlugin for Extract {
    type Input = ExtractInput;
    type Output = ExtractOutput;
    const NAME: &'static str = "core.extract";
    const DESCRIPTION: &'static str =
        "Unpack a tar(.gz) archive, refusing entries that escape the destination.";

    async fn run(
        &self,
        ctx: &PluginContext,
        i: ExtractInput,
    ) -> Result<ExtractOutput, PluginError> {
        let archive = ctx.resolve(&i.archive);
        let dest = if i.dest.is_absolute() {
            i.dest
        } else {
            ctx.workspace.root().join(i.dest)
        };
        let opts = ExtractOptions {
            allow_links: i.allow_links,
            strip_components: i.strip_components,
            ..ExtractOptions::default()
        };
        let written = kiti_artifact::extract_tar_async(archive, dest.clone(), opts)
            .await
            .map_err(artifact_error)?;
        Ok(ExtractOutput {
            dir: dest,
            entries: written.len(),
        })
    }
}

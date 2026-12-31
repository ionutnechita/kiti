// SPDX-License-Identifier: Apache-2.0
use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kiti_api::v1alpha1::{Command, ExecutorSpec, Step};
use kiti_exec::{Cmd, shell_join};
use kiti_template::Engine;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::spec::parse_mode;
use crate::{ExecutorError, Inventory, Report, Staging, Status, StepReport, Target, TargetResult};

/// Pushes an image archive (its bytes) into the Day-0 registry as the
/// given `repository:tag`; returns the pushed reference.
pub type PushImageFn = Arc<
    dyn Fn(Vec<u8>, String) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>>
        + Send
        + Sync,
>;

/// Where `pushImage` commands push to.
#[derive(Clone)]
pub struct ImagePusher(pub PushImageFn);

impl fmt::Debug for ImagePusher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ImagePusher")
    }
}

/// Pushes a local file into the Day-0 registry: its path, the file name to
/// record, and the artifact's `name:tag`; returns the pushed reference.
pub type PushFileFn = Arc<
    dyn Fn(
            PathBuf,
            Option<String>,
            String,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>>
        + Send
        + Sync,
>;

/// Where `pushFile` commands push to.
#[derive(Clone)]
pub struct FilePusher {
    pub push: PushFileFn,
    /// Where files of nodes are kept meanwhile.
    pub staging: Staging,
}

impl fmt::Debug for FilePusher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FilePusher")
    }
}

/// Exports an image of the Day-0 host's container store as a `docker
/// save` archive (its bytes).
pub type ExportImageFn = Arc<
    dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send>> + Send + Sync,
>;

/// Where `pushImage` with `localImage` reads images from.
#[derive(Clone)]
pub struct ImageExporter(pub ExportImageFn);

impl fmt::Debug for ImageExporter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ImageExporter")
    }
}

impl ImageExporter {
    /// The Day-0 host's Docker or Podman, found like kiti's own containers
    /// are; archives are kept in `staging` meanwhile.
    pub fn local_runtime(staging: Staging) -> Self {
        Self(Arc::new(move |image| {
            let staging = staging.clone();
            Box::pin(async move {
                let rt = kiti_container::Runtime::connect(kiti_container::RuntimePreference::Auto)
                    .await
                    .map_err(|e| e.to_string())?;
                let dir = staging.dir().map_err(|e| format!("staging: {e}"))?;
                let file = dir.path().join("image.tar");
                rt.export_image(&image, &file)
                    .await
                    .map_err(|e| e.to_string())?;
                tokio::fs::read(&file)
                    .await
                    .map_err(|e| format!("{}: {e}", file.display()))
            })
        }))
    }
}

/// Options for one run.
#[derive(Clone, Debug, Default)]
pub struct RunOptions {
    /// Exposed to templates as `vars`.
    pub vars: BTreeMap<String, Value>,
    /// Further top-level template names (`kit`, `host`, `registry`,
    /// `workspace`); `target`, `node` and `vars` cannot be replaced.
    pub globals: serde_json::Map<String, Value>,
    /// Needed by `pushImage` commands.
    pub pusher: Option<ImagePusher>,
    /// Needed by `pushFile` commands.
    pub file_pusher: Option<FilePusher>,
    /// Needed by `pushImage` commands with `localImage`.
    pub exporter: Option<ImageExporter>,
    /// Directory relative `put.src` / `fetch.dst` resolve against.
    pub base_dir: PathBuf,
    /// Render and report, do not execute.
    pub dry_run: bool,
}

/// Runs executor specs. Cheap to clone.
#[derive(Clone, Debug, Default)]
pub struct Runner {
    engine: Arc<Engine>,
}

impl Runner {
    pub fn new(engine: Arc<Engine>) -> Self {
        Self { engine }
    }

    /// Run every step in order. Selector errors abort before anything runs.
    pub async fn run(
        &self,
        spec: &ExecutorSpec,
        inventory: &Inventory,
        opts: &RunOptions,
    ) -> Result<Report, ExecutorError> {
        crate::validate_spec(spec)?;
        // Resolve all selectors first: a typo in step 5 must not surface
        // after steps 1–4 already changed machines.
        let plan: Vec<(&Step, Vec<Target>)> = spec
            .steps
            .iter()
            .map(|s| inventory.select(&s.name, &s.targets).map(|t| (s, t)))
            .collect::<Result<_, _>>()?;

        let opts = Arc::new(opts.clone());
        let sem = Arc::new(Semaphore::new(spec.concurrency));
        let mut report = Report::default();
        for (step, targets) in plan {
            tracing::info!(step = %step.name, targets = targets.len(), "step");
            let mut set = JoinSet::new();
            for (idx, target) in targets.into_iter().enumerate() {
                let (engine, opts, sem) = (self.engine.clone(), opts.clone(), sem.clone());
                let (step, default_timeout) = (step.clone(), spec.timeout);
                set.spawn(async move {
                    let _permit = sem.acquire_owned().await.expect("semaphore never closed");
                    let start = Instant::now();
                    let status = run_target(&engine, &step, &target, &opts, default_timeout).await;
                    let r = TargetResult {
                        target: target.name.clone(),
                        status,
                        duration_ms: start.elapsed().as_millis(),
                    };
                    (idx, r)
                });
            }
            let mut results: Vec<(usize, TargetResult)> = Vec::new();
            while let Some(joined) = set.join_next().await {
                results.push(joined.expect("target task panicked"));
            }
            results.sort_by_key(|(i, _)| *i);
            let sr = StepReport {
                name: step.name.clone(),
                results: results.into_iter().map(|(_, r)| r).collect(),
            };
            let stop = sr.failed() && !step.continue_on_error;
            report.steps.push(sr);
            if stop {
                report.stopped_at = Some(step.name.clone());
                break;
            }
        }
        Ok(report)
    }
}

async fn run_target(
    engine: &Engine,
    step: &Step,
    target: &Target,
    opts: &RunOptions,
    default_timeout: Option<Duration>,
) -> Status {
    let mut ctx = Value::Object(opts.globals.clone());
    ctx["target"] = json!(target.name);
    ctx["node"] = json!(target.node_view());
    ctx["vars"] = json!(opts.vars);
    let label = format!("{}/{}", step.name, target.name);
    if let Some(expr) = &step.when {
        match engine.eval_bool(&format!("{label} when"), expr, &ctx) {
            Ok(false) => return Status::Skipped,
            Ok(true) => {}
            Err(e) => return Status::Failed(e.to_string()),
        }
    }
    let mut planned = Vec::new();
    for (i, cmd) in step.commands.iter().enumerate() {
        let name = format!("{label} command {}", i + 1);
        if let Some(expr) = cmd.when() {
            match engine.eval_bool(&format!("{name} when"), expr, &ctx) {
                Ok(false) => {
                    if opts.dry_run {
                        planned.push(format!("skipped command {} (when)", i + 1));
                    }
                    continue;
                }
                Ok(true) => {}
                Err(e) => return Status::Failed(e.to_string()),
            }
        }
        let action = match prepare(engine, &name, cmd, &ctx, opts, default_timeout) {
            Ok(a) => a,
            Err(e) => return Status::Failed(e),
        };
        if opts.dry_run {
            planned.push(action.describe());
            continue;
        }
        if let Err(e) = action.execute(target, opts).await {
            return Status::Failed(e);
        }
    }
    if opts.dry_run {
        Status::Planned(planned)
    } else {
        Status::Ok
    }
}

/// A command with every template rendered.
enum Action {
    Exec(Cmd),
    Put {
        data: Vec<u8>,
        dst: PathBuf,
        mode: u32,
        sudo: bool,
    },
    Fetch {
        src: PathBuf,
        dst: PathBuf,
        sudo: bool,
    },
    PushImage {
        source: ImageSource,
        image: String,
        sudo: bool,
    },
    PushFile {
        src: PathBuf,
        artifact: String,
        sudo: bool,
    },
}

/// Where a `pushImage` command takes its image from.
enum ImageSource {
    Archive(PathBuf),
    Local(String),
}

impl Action {
    fn describe(&self) -> String {
        match self {
            Self::Exec(c) => {
                format!(
                    "{}{}",
                    if c.sudo { "sudo " } else { "" },
                    shell_join(&c.argv)
                )
            }
            Self::Put {
                data,
                dst,
                mode,
                sudo,
            } => format!(
                "put {} ({} bytes, mode {mode:o}){}",
                dst.display(),
                data.len(),
                if *sudo { " as root" } else { "" }
            ),
            Self::Fetch { src, dst, .. } => format!("fetch {} -> {}", src.display(), dst.display()),
            Self::PushImage {
                source: ImageSource::Archive(archive),
                image,
                ..
            } => format!("push image {} -> <registry>/{image}", archive.display()),
            Self::PushImage {
                source: ImageSource::Local(local),
                image,
                ..
            } => format!("push local image {local} -> <registry>/{image}"),
            Self::PushFile { src, artifact, .. } => {
                format!("push file {} as artifact {artifact}", src.display())
            }
        }
    }

    async fn execute(self, target: &Target, opts: &RunOptions) -> Result<(), String> {
        let t = &target.transport;
        match self {
            Self::Exec(cmd) => t.run(&cmd).await.map(drop).map_err(|e| e.to_string()),
            Self::Put {
                data,
                dst,
                mode,
                sudo,
            } => t
                .put(&data, &dst, mode, sudo)
                .await
                .map_err(|e| e.to_string()),
            Self::Fetch { src, dst, sudo } => {
                let data = t.get(&src, sudo).await.map_err(|e| e.to_string())?;
                let dst = opts.base_dir.join(dst);
                if let Some(parent) = dst.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("{}: {e}", parent.display()))?;
                }
                // It may be a credential (an admin kubeconfig, a key).
                kiti_core::fs::write_atomic(&dst, &data, kiti_core::fs::MODE_SECRET)
                    .map_err(|e| format!("{}: {e}", dst.display()))
            }
            Self::PushImage {
                source,
                image,
                sudo,
            } => {
                let push = opts
                    .pusher
                    .as_ref()
                    .ok_or("`pushImage` needs a Day-0 registry (run the spec for a kit)")?;
                let data = match source {
                    ImageSource::Archive(archive) => {
                        t.get(&archive, sudo).await.map_err(|e| e.to_string())?
                    }
                    ImageSource::Local(local) => {
                        let export = opts
                            .exporter
                            .as_ref()
                            .ok_or("`localImage` needs the Day-0 host's container runtime")?;
                        (export.0)(local).await?
                    }
                };
                let pushed = (push.0)(data, image).await?;
                tracing::info!(target = %target.name, image = %pushed, "image pushed");
                Ok(())
            }
            Self::PushFile {
                src,
                artifact,
                sudo,
            } => {
                let pusher = opts
                    .file_pusher
                    .as_ref()
                    .ok_or("`pushFile` needs a Day-0 registry (run the spec for a kit)")?;
                let name = src.file_name().and_then(|n| n.to_str()).map(str::to_owned);
                let staged;
                let file = if target.node.is_none() && !sudo {
                    src
                } else {
                    staged = pusher.staging.dir().map_err(|e| format!("staging: {e}"))?;
                    let file = staged.path().join("file");
                    t.get_file(&src, &file, sudo)
                        .await
                        .map_err(|e| e.to_string())?;
                    file
                };
                let pushed = (pusher.push)(file, name, artifact).await?;
                tracing::info!(target = %target.name, artifact = %pushed, "file pushed");
                Ok(())
            }
        }
    }
}

fn prepare(
    engine: &Engine,
    name: &str,
    cmd: &Command,
    ctx: &Value,
    opts: &RunOptions,
    default_timeout: Option<Duration>,
) -> Result<Action, String> {
    let r = |s: &str| engine.render(name, s, ctx).map_err(|e| e.to_string());
    let env = |m: &BTreeMap<String, String>| -> Result<Vec<(String, String)>, String> {
        m.iter().map(|(k, v)| Ok((k.clone(), r(v)?))).collect()
    };
    Ok(match cmd {
        Command::Run(c) => {
            let argv = c.argv.iter().map(|a| r(a)).collect::<Result<Vec<_>, _>>()?;
            let mut out = Cmd::new(argv).sudo(c.sudo);
            out.env = env(&c.env)?;
            out.timeout = c.timeout.or(default_timeout);
            Action::Exec(out)
        }
        Command::Script(c) => {
            let mut out =
                Cmd::new(["sh".to_owned(), "-euc".to_owned(), r(&c.script)?]).sudo(c.sudo);
            out.env = env(&c.env)?;
            out.timeout = c.timeout.or(default_timeout);
            Action::Exec(out)
        }
        Command::Put(c) => {
            let data = match (&c.content, &c.src) {
                (Some(content), _) => r(content)?.into_bytes(),
                (None, Some(src)) => {
                    let p = opts.base_dir.join(src);
                    std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?
                }
                (None, None) => unreachable!("validated: exactly one of content/src"),
            };
            Action::Put {
                data,
                dst: PathBuf::from(r(&c.dst)?),
                mode: parse_mode(&c.mode)?,
                sudo: c.sudo,
            }
        }
        Command::PushImage(c) => Action::PushImage {
            source: match (&c.archive, &c.local_image) {
                (Some(a), _) => ImageSource::Archive(PathBuf::from(r(a)?)),
                (None, Some(l)) => ImageSource::Local(r(l)?),
                (None, None) => unreachable!("validated: archive or localImage"),
            },
            image: r(&c.image)?,
            sudo: c.sudo,
        },
        Command::PushFile(c) => Action::PushFile {
            src: PathBuf::from(r(&c.src)?),
            artifact: r(&c.artifact)?,
            sudo: c.sudo,
        },
        Command::Fetch(c) => Action::Fetch {
            src: PathBuf::from(r(&c.src)?),
            dst: PathBuf::from(r(&c.dst)?),
            sudo: c.sudo,
        },
    })
}

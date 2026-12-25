// SPDX-License-Identifier: Apache-2.0
use std::collections::BTreeMap;
use std::process::ExitCode;
use std::sync::Arc;

use kiti_core::redact::redact;
use kiti_executor::{RunOptions, Runner};
use kiti_plugins::inventory::{self, UnknownHosts};

use crate::cli::{ExecRun, Output};

pub(crate) async fn run(args: &ExecRun, output: Output) -> miette::Result<ExitCode> {
    let loaded = crate::day0::load_valid(&args.kit)?;
    let (spec, spec_dir) = kiti_executor::load_spec(&args.spec)?;

    let unknown = if args.accept_new_host_keys {
        UnknownHosts::AcceptNew
    } else {
        UnknownHosts::Reject
    };
    // Nothing runs in a dry run; placeholders avoid connecting.
    let inventory = inventory::connect(&loaded, unknown, args.dry_run).await?;

    let opts = RunOptions {
        vars: args
            .vars
            .iter()
            .map(|(k, v)| (k.clone(), serde_json::Value::from(v.as_str())))
            .collect::<BTreeMap<_, _>>(),
        globals: kiti_service::executor_context(&loaded),
        pusher: kiti_service::image_pusher(&loaded)?,
        exporter: Some(kiti_service::image_exporter(&loaded)),
        base_dir: spec_dir,
        dry_run: args.dry_run,
    };
    let report = Runner::new(Arc::new(kiti_template::Engine::new()))
        .run(&spec.spec, &inventory, &opts)
        .await?;
    match output {
        Output::Json => println!("{}", crate::redacted_json(&report)?),
        Output::Text => print!("{}", redact(&report.to_string())),
    }
    Ok(if report.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(crate::EXIT_FAILURE)
    })
}

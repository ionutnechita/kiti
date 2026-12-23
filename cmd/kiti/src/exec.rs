// SPDX-License-Identifier: Apache-2.0
use std::collections::BTreeMap;
use std::process::ExitCode;
use std::sync::Arc;

use kiti_api::v1alpha1::Node;
use kiti_exec::{Local, Transport};
use kiti_executor::{Inventory, RunOptions, Runner, Target};
use kiti_ssh::{Auth, HostKeyPolicy, SshConfig, SshTransport};
use miette::IntoDiagnostic;

use crate::cli::{ExecRun, Output};

pub(crate) async fn run(args: &ExecRun, output: Output) -> miette::Result<ExitCode> {
    let loaded = crate::day0::load_valid(&args.kit)?;
    let (spec, spec_dir) = kiti_executor::load_spec(&args.spec)?;

    let mut inventory = Inventory {
        day0: Some(Target::day0(Arc::new(Local::default()))),
        nodes: Vec::new(),
    };
    let nodes = &loaded.kit.spec.nodes;
    if args.dry_run {
        // Nothing runs in a dry run; placeholders avoid connecting.
        inventory.nodes = nodes
            .iter()
            .map(|n| Target::node(n.clone(), Arc::new(Local::new(n.name.clone()))))
            .collect();
    } else {
        let mut set = tokio::task::JoinSet::new();
        for (i, n) in nodes.iter().enumerate() {
            let cfg = ssh_config(n, &loaded.base_dir, args.accept_new_host_keys)?;
            set.spawn(async move { (i, SshTransport::connect(cfg).await) });
        }
        let mut connected: Vec<(usize, Arc<dyn Transport>)> = Vec::new();
        while let Some(j) = set.join_next().await {
            let (i, t) = j.into_diagnostic()?;
            connected.push((i, Arc::new(t?)));
        }
        connected.sort_by_key(|(i, _)| *i);
        inventory.nodes = connected
            .into_iter()
            .map(|(i, t)| Target::node(nodes[i].clone(), t))
            .collect();
    }

    let opts = RunOptions {
        vars: args
            .vars
            .iter()
            .map(|(k, v)| (k.clone(), serde_json::Value::from(v.as_str())))
            .collect::<BTreeMap<_, _>>(),
        base_dir: spec_dir,
        dry_run: args.dry_run,
    };
    let report = Runner::new(Arc::new(kiti_template::Engine::new()))
        .run(&spec.spec, &inventory, &opts)
        .await?;
    match output {
        Output::Json => println!(
            "{}",
            serde_json::to_string_pretty(&report).into_diagnostic()?
        ),
        Output::Text => print!("{report}"),
    }
    Ok(if report.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(crate::EXIT_FAILURE)
    })
}

fn ssh_config(node: &Node, base: &std::path::Path, accept_new: bool) -> miette::Result<SshConfig> {
    let Some(ssh) = &node.ssh else {
        miette::bail!("node `{}` has no `ssh` settings", node.name);
    };
    let auth = match (&ssh.key, &ssh.password) {
        (Some(k), _) => Auth::Key {
            private_key: k.resolve(base)?,
            passphrase: None,
        },
        (None, Some(p)) => Auth::Password(p.resolve(base)?),
        (None, None) => Auth::Agent,
    };
    let path = kiti_ssh::default_known_hosts_path()
        .ok_or_else(|| miette::miette!("cannot locate ~/.ssh/known_hosts: HOME is not set"))?;
    let policy = match (&ssh.host_key, accept_new) {
        (Some(pin), _) => HostKeyPolicy::Pinned(pin.clone()),
        (None, true) => HostKeyPolicy::AcceptNew { path },
        (None, false) => HostKeyPolicy::KnownHosts { path },
    };
    Ok(SshConfig::new(
        node.name.clone(),
        node.address.to_string(),
        ssh.user.clone(),
        auth,
        policy,
    )
    .port(ssh.port))
}

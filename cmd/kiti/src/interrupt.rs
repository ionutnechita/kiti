// SPDX-License-Identifier: Apache-2.0
//! Cleaning up when SIGINT, SIGTERM or SIGHUP ends kiti.
//!
//! Both ways end kiti right away, as ending the runtime would wait for
//! blocked reads, and by the signal itself, so that a shell script calling
//! kiti stops at a Ctrl-C too.

use std::os::unix::process::CommandExt as _;
use std::process::{Command, ExitCode};
use std::task::Poll;

use miette::IntoDiagnostic as _;
use tokio::signal::unix::{SignalKind, signal};

/// Run `f`; on a signal drop it, which removes its temporary files, and exit.
pub(crate) async fn drop_on_signal(
    f: impl Future<Output = miette::Result<ExitCode>>,
) -> miette::Result<ExitCode> {
    let signalled = signalled()?;
    let mut f = Box::pin(f);
    let signal = tokio::select! {
        r = &mut f => return r,
        signal = signalled => signal,
    };
    drop(f);
    die_of(signal)
}

/// From now on, a signal ends kiti after `cleanup`. Running commands are left
/// alone: they get a Ctrl-C themselves and end as they want.
pub(crate) fn exit_on_signal(cleanup: impl FnOnce() + Send + 'static) -> miette::Result<()> {
    // A thread of its own, so that no blocked command can delay it.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
        .into_diagnostic()?;
    let signalled = {
        let _in_rt = rt.enter();
        signalled()?
    };
    std::thread::Builder::new()
        .name("signals".into())
        .spawn(move || {
            let signal = rt.block_on(signalled);
            cleanup();
            die_of(signal)
        })
        .into_diagnostic()?;
    Ok(())
}

/// End by `signal`. Writes nothing: the terminal may be gone, or a pager may
/// have stopped reading.
fn die_of(signal: i32) -> ! {
    // Replacing the process resets the signal's handler.
    let _ = Command::new("/bin/sh")
        .args(["-c", &format!("kill -{signal} $$")])
        .exec();
    std::process::exit(128 + signal)
}

/// Waits for a signal; its number. Signals ignored when kiti was
/// started (`nohup`, background jobs of scripts) stay ignored.
fn signalled() -> miette::Result<impl Future<Output = i32> + Send + use<>> {
    let ignored = ignored_signals();
    let mut signals = Vec::new();
    for kind in [
        SignalKind::hangup(),
        SignalKind::interrupt(),
        SignalKind::terminate(),
    ] {
        let number = kind.as_raw_value();
        if ignored >> (number - 1) & 1 == 0 {
            signals.push((number, signal(kind).into_diagnostic()?));
        }
    }
    Ok(std::future::poll_fn(move |cx| {
        for (number, s) in &mut signals {
            if s.poll_recv(cx).is_ready() {
                return Poll::Ready(*number);
            }
        }
        Poll::Pending
    }))
}

/// Bit `n - 1` for every ignored signal `n`; none when `/proc` cannot tell.
fn ignored_signals() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            let mask = s.lines().find_map(|l| l.strip_prefix("SigIgn:"))?;
            u64::from_str_radix(mask.trim(), 16).ok()
        })
        .unwrap_or(0)
}

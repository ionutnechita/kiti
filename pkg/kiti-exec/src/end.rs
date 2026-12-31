// SPDX-License-Identifier: Apache-2.0
//! Ending a local command together with the processes it started.
//!
//! A process group of its own would be simpler, but Ctrl-C in a terminal
//! would no longer reach the command. So its descendants are looked up in
//! `/proc`. Those that detached themselves before (their parent ended) are
//! not found, and processes of another user cannot be killed: `sudo` passes
//! SIGTERM on to its command, but not to what that started.

use std::os::unix::process::CommandExt as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Between SIGTERM and SIGKILL when a command timed out.
pub(crate) const TIMEOUT_GRACE: Duration = Duration::from_secs(5);
/// The same when nobody waits for the command any more; shorter than the
/// pause before a workflow step is tried again.
const DROP_GRACE: Duration = Duration::from_millis(500);
/// How long killed processes may take to disappear.
const KILL_WAIT: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(50);

/// A process; the start time tells it from a later one with its number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Id {
    pid: u32,
    start: u64,
}

#[derive(Debug)]
struct Process {
    id: Id,
    parent: u32,
    name: String,
    ended: bool,
}

impl Process {
    /// From `/proc/<pid>/stat`: `pid (name) state parent …`.
    fn read(pid: u32) -> Option<Self> {
        let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
        let stat = String::from_utf8_lossy(&stat);
        let (name, rest) = stat.split_once('(')?.1.rsplit_once(')')?;
        let fields: Vec<&str> = rest.split_whitespace().collect();
        Some(Self {
            id: Id {
                pid,
                start: fields.get(19)?.parse().ok()?,
            },
            parent: fields.get(1)?.parse().ok()?,
            name: name.to_owned(),
            ended: matches!(*fields.first()?, "Z" | "X"),
        })
    }

    fn all() -> Vec<Self> {
        std::fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
            .filter_map(Self::read)
            .collect()
    }

    /// Whether SIGKILL is of use: `sudo` accepts it, but would leave its
    /// command behind.
    fn killable(&self) -> bool {
        let me = effective_uid("self");
        me == Some(0) || me == effective_uid(&self.id.pid.to_string())
    }
}

fn effective_uid(pid: &str) -> Option<u32> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let uids = status.lines().find_map(|l| l.strip_prefix("Uid:"))?;
    uids.split_whitespace().nth(1)?.parse().ok()
}

/// A command and the descendants seen so far.
#[derive(Debug)]
pub(crate) struct Tree(Vec<Id>);

impl Tree {
    /// Whether `/proc` shows this process under its own number: not when it
    /// is missing or belongs to another PID namespace.
    pub(crate) fn supported() -> bool {
        std::fs::read_link("/proc/self")
            .is_ok_and(|p| p.as_os_str() == std::process::id().to_string().as_str())
    }

    /// The tree of the child `pid`, not waited for yet.
    pub(crate) fn new(pid: Option<u32>) -> Self {
        Self(
            pid.and_then(Process::read)
                .map(|p| p.id)
                .into_iter()
                .collect(),
        )
    }

    /// The processes that still run, new descendants included.
    fn running(&mut self) -> Vec<Process> {
        let all = Process::all();
        loop {
            let known = self.0.len();
            for p in &all {
                let child = all
                    .iter()
                    .any(|q| q.id.pid == p.parent && self.0.contains(&q.id));
                if child && !self.0.contains(&p.id) {
                    self.0.push(p.id);
                }
            }
            if self.0.len() == known {
                break;
            }
        }
        all.into_iter()
            .filter(|p| !p.ended && self.0.contains(&p.id))
            .collect()
    }

    /// Send SIGTERM; false when none of its processes was found.
    pub(crate) fn terminate(&mut self) -> bool {
        let running = self.running();
        signal("TERM", &running);
        !running.is_empty()
    }

    /// Wait up to `grace`, then kill what is left. Returns the processes
    /// that still run.
    pub(crate) fn finish(mut self, grace: Duration) -> Vec<String> {
        let start = Instant::now();
        loop {
            let mut running = self.running();
            let waited = start.elapsed();
            if running.is_empty() || waited >= grace + KILL_WAIT {
                return running
                    .iter()
                    .map(|p| format!("{} (pid {})", p.name, p.id.pid))
                    .collect();
            }
            if waited >= grace {
                running.retain(Process::killable);
                signal("KILL", &running);
            }
            std::thread::sleep(POLL);
        }
    }
}

/// Send `signal` to `processes`; those of other users ignore it. The sender
/// has a process group of its own because `sudo` does not pass on signals
/// that come from its command's group.
fn signal(signal: &str, processes: &[Process]) {
    if processes.is_empty() {
        return;
    }
    let sent = Command::new("/bin/sh")
        .args(["-c", "kill -s \"$0\" \"$@\"", signal])
        .args(processes.iter().map(|p| p.id.pid.to_string()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .status();
    if let Err(e) = sent {
        tracing::warn!("cannot send SIG{signal}: {e}");
    }
}

/// Ends a child process and what it started when dropped: SIGTERM, then
/// SIGKILL half a second later.
#[derive(Debug)]
pub struct EndOnDrop(Option<Tree>);

impl EndOnDrop {
    /// Whether this works here; use `kill_on_drop` otherwise.
    pub fn supported() -> bool {
        Tree::supported()
    }

    /// For the child `pid`, not waited for yet.
    pub fn new(pid: Option<u32>) -> Self {
        Self(Tree::supported().then(|| Tree::new(pid)))
    }

    pub(crate) fn take(&mut self) -> Option<Tree> {
        self.0.take()
    }

    /// The process ended by itself: do nothing any more.
    pub fn release(&mut self) {
        self.0 = None;
    }

    /// End it now; false when there is nothing to do or no way to do it.
    pub fn end(&mut self) -> bool {
        let Some(mut tree) = self.take() else {
            return false;
        };
        tree.terminate();
        // The runtime waits for this before it ends.
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn_blocking(move || {
                let left = tree.finish(DROP_GRACE);
                if !left.is_empty() {
                    tracing::warn!("a stopped command left {} running", left.join(", "));
                }
            });
        }
        true
    }
}

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        self.end();
    }
}

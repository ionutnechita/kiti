// SPDX-License-Identifier: Apache-2.0
//! The local transport with a `sudo` that, like the real one by default,
//! starts commands with a fresh environment.

use std::os::unix::fs::PermissionsExt as _;

use kiti_exec::{Cmd, Local, Transport as _};

/// Set in the copy of this test that runs with the stub on its `PATH`.
const INNER: &str = "KITI_TEST_STUB_SUDO";

#[test]
fn commands_run_with_sudo() {
    if std::env::var_os(INNER).is_some() {
        return with_stub_sudo();
    }
    let d = tempfile::tempdir().unwrap();
    let sudo = d.path().join("sudo");
    std::fs::write(
        &sudo,
        "#!/bin/sh\n[ \"$1 $2\" = '-n --' ] || exit 9\nshift 2\n\
         exec env -i PATH=\"$PATH\" SUDO_USER=op \"$@\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&sudo, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        d.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    // The test runs itself again: `PATH` cannot be changed safely here.
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "commands_run_with_sudo", "--nocapture"])
        .env("PATH", path)
        .env(INNER, "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::main(flavor = "current_thread")]
async fn with_stub_sudo() {
    let l = Local::default();
    let show = Cmd::new(["sh", "-c", "printf '%s|%s' \"$A\" \"$SUDO_USER\""]);
    let out = l.run(&show.clone().env("A", "1 $x 'y'")).await.unwrap();
    assert_eq!(out.stdout_str(), "1 $x 'y'|");
    let out = l.run(&show.env("A", "1 $x 'y'").sudo(true)).await.unwrap();
    assert_eq!(out.stdout_str(), "1 $x 'y'|op");

    let d = tempfile::tempdir().unwrap();
    let dst = d.path().join("it's a file");
    for data in [&b"data"[..], b""] {
        l.put(data, &dst, 0o640, true).await.unwrap();
        assert_eq!(l.get(&dst, true).await.unwrap(), data);
        let mode = std::fs::metadata(&dst).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o640);
    }
}

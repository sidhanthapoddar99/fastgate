//! Runs one test of this binary again, alone in a child process that its caller prepares.

use std::path::Path;
use std::process::{Command, Output};

/// The command that runs test `name` of `module` alone and shows what it writes.
pub(crate) fn again(module: &str, name: &str) -> Command {
    let test = format!("{module}::{name}");
    let mut command = Command::new(std::env::current_exe().expect("test binary"));
    command.args(["--exact", test.trim_start_matches("fastgate_exec::")]);
    command.arg("--nocapture");
    command
}

/// As [`again`], in the folder `dir`, which is also the only place it looks for programs, so it
/// finds the [`client`]s there and none of the host's.
pub(crate) fn scripted(module: &str, name: &str, dir: &Path) -> Command {
    let mut command = again(module, name);
    command.current_dir(dir).env("PATH", dir);
    command
}

/// Writes the shell script `body` as the system client `name` in `dir`.
pub(crate) fn client(dir: &Path, name: &str, body: &str) {
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("scripted client");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).expect("executable");
}

/// Links the host's own client `name` into `dir`, for a child that finds programs only there.
pub(crate) fn host_client(dir: &Path, name: &str) {
    let host = fastgate_base::executable::program(name);
    std::os::unix::fs::symlink(host, dir.join(name)).expect("host client");
}

/// Fails unless the one test ran and passed, because a wrong name runs no test and still exits 0.
/// Returns what it wrote to stderr.
#[track_caller]
pub(crate) fn passed(output: &Output, case: &str) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.success() && stdout.contains("1 passed;"),
        "{case}: {}\n{stdout}\n{stderr}",
        output.status
    );
    stderr
}

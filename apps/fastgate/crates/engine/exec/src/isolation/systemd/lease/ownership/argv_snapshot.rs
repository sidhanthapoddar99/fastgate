//! The exact words and environment a run's slice and launcher scope send to the user manager:
//! the `busctl` StartTransientUnit call that makes the run slice, and the `systemd-run` scope the
//! launcher runs in. Each is pinned for a fixed set of inputs in `argv_snapshot/<io>.txt`, one
//! file per answer of "does the manager delegate `io`", because that answer adds a property.
//! Live values (the call's remaining timeout and the manager's runtime folder) are masked. The
//! caller's own `XDG_RUNTIME_DIR`, which `keep_runtime` passes on only when it differs from the
//! manager's, depends on the test's environment and is left out. `FASTGATE_WRITE_GOLDEN=1`
//! writes the file again after a deliberate change.

use super::*;
use crate::isolation::systemd::cgroup::manager::manager_runtime;
use crate::isolation::systemd::lease::MemoryHigh;
use crate::isolation::systemd::scope::name as units;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

/// The variables the shim client reports, set or unset.
const SEEN: &[&str] = &[
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "LC_ALL",
    "SYSTEMD_COLORS",
    "SYSTEMD_BUS_TIMEOUT",
    "SYSTEMD_LOG_LEVEL",
    "SYSTEMD_LOG_TARGET",
    "SYSTEMD_LOG_LOCATION",
    "SYSTEMD_LOG_TIME",
    "SYSTEMD_LOG_TID",
    "SYSTEMD_LOG_COLOR",
    "SYSTEMD_LOG_RATELIMIT_KMSG",
    "SYSTEMD_EXEC_PID",
    "DEBUG_INVOCATION",
];

/// A slice named the way `Slice::for_run_at` names one, from a fixed key and a fixed caller cgroup.
fn fixed_slice() -> Slice {
    let own = Path::new(
        "/sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/app-fixture.scope",
    );
    let unit = units::component('q', "fixture/1/2/3");
    let (name, rel) = super::super::run_placement(Some(own), &unit);
    Slice {
        scope: super::super::scope_unit(&name),
        dir: PathBuf::from("/sys/fs/cgroup/fixture-manager").join(rel),
        name,
    }
}

fn mask(word: &str) -> String {
    let runtime = manager_runtime();
    let word = word.replace(&*runtime.to_string_lossy(), "<manager runtime>");
    if let Some(rest) = word.strip_prefix("--timeout=")
        && rest.ends_with("us")
    {
        return "--timeout=<remaining>us".into();
    }
    if let Some(rest) = word.strip_prefix("SYSTEMD_BUS_TIMEOUT=")
        && rest.ends_with("us")
    {
        return "SYSTEMD_BUS_TIMEOUT=<remaining>us".into();
    }
    word
}

/// A `busctl` stand-in that writes its name, words and the variables in [`SEEN`] to `out`, then
/// fails the way a lost reply does, so the caller stops after one call.
fn shim(dir: &Path, out: &Path) -> PathBuf {
    let mut script = String::from("#!/bin/sh\n{\n  printf 'program: %s\\n' \"${0##*/}\"\n");
    script.push_str("  for word in \"$@\"; do printf 'word: %s\\n' \"$word\"; done\n");
    for name in SEEN {
        let _ = writeln!(
            script,
            "  if [ \"${{{name}+set}}\" = set ]; then printf 'env: {name}=%s\\n' \"${name}\"; \
             else printf 'env: {name} unset\\n'; fi"
        );
    }
    let _ = writeln!(script, "}} > '{}'\nexit 1", out.display());
    let path = dir.join("busctl");
    std::fs::write(&path, script).expect("the shim client");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).expect("chmod");
    runnable(&path, out);
    path
}

/// Runs the new shim once, so the call under test never meets "text file busy": a child that
/// another test thread forked while the shim was open for writing holds that descriptor until
/// it execs, and the kernel refuses to run a file open for writing until then.
fn runnable(path: &Path, out: &Path) {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        match Command::new(path).status() {
            Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(10));
            }
            other => {
                other.expect("the shim client runs");
                break;
            }
        }
    }
    std::fs::remove_file(out).expect("the shim's first record");
}

fn create_call(slice: &Slice, bytes: u64, weight: u32, high: MemoryHigh) -> String {
    let dir = tempfile::tempdir().expect("shim folder");
    let out = dir.path().join("call");
    let client = user_command(&shim(dir.path(), &out).to_string_lossy());
    let result = slice.create_budgeted(client, "fixture+1.ack", bytes, weight, high);
    assert!(result.is_err(), "the shim never confirms a create");
    let text = std::fs::read_to_string(&out).expect("the shim ran");
    text.lines()
        .map(|line| match line.split_once(": ") {
            Some((tag, value)) => format!("{tag}: {}\n", mask(value)),
            None => format!("{line}\n"),
        })
        .collect()
}

fn scope_call(command: &Command) -> String {
    let mut text = format!("program: {}\n", command.get_program().to_string_lossy());
    for word in command.get_args() {
        let word = word.to_string_lossy();
        if word.starts_with("--setenv=XDG_RUNTIME_DIR=") {
            continue;
        }
        let _ = writeln!(text, "word: {}", mask(&word));
    }
    let mut envs: Vec<_> = command.get_envs().collect();
    envs.sort();
    for (name, value) in envs {
        let name = name.to_string_lossy();
        match value {
            Some(value) => {
                let _ = writeln!(
                    text,
                    "env: {}",
                    mask(&format!("{name}={}", value.to_string_lossy()))
                );
            }
            None => {
                let _ = writeln!(text, "env: {name} removed");
            }
        }
    }
    text
}

fn snapshot() -> String {
    let slice = fixed_slice();
    let mut out = format!("slice: {}\nscope: {}\n\n", slice.name, slice.scope);
    for (title, bytes, weight, high) in [
        (
            "create, edit weight, no high line",
            1 << 30,
            crate::isolation::systemd::lease::EDIT_WEIGHT,
            MemoryHigh::Unlimited,
        ),
        (
            "create, suite weight, no high line",
            1 << 30,
            crate::isolation::systemd::lease::SUITE_WEIGHT,
            MemoryHigh::Unlimited,
        ),
        (
            "create, edit weight, gate high line",
            3 << 30,
            crate::isolation::systemd::lease::EDIT_WEIGHT,
            MemoryHigh::Gate,
        ),
    ] {
        let _ = writeln!(out, "== busctl: {title}");
        out.push_str(&create_call(&slice, bytes, weight, high));
        out.push('\n');
    }
    let launcher: Vec<OsString> = ["/fixture/fastgate", "__launch", "--fixture"]
        .into_iter()
        .map(OsString::from)
        .collect();
    for (title, cap, write_cap) in [
        ("scope, memory cap, no write cap", Some(1 << 30), false),
        ("scope, memory cap, write cap", Some(1 << 30), true),
        ("scope, no memory cap", None, false),
    ] {
        let _ = writeln!(out, "== systemd-run: {title}");
        out.push_str(&scope_call(&slice.command_owned(
            &launcher,
            cap,
            "fixture+1.ack",
            write_cap,
        )));
        out.push('\n');
    }
    out
}

#[test]
fn the_run_slice_and_launcher_scope_send_the_pinned_words() {
    let io = if crate::isolation::systemd::scope::io_available() {
        "io"
    } else {
        "no-io"
    };
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/isolation/systemd/lease/ownership/argv_snapshot")
        .join(format!("{io}.txt"));
    let now = snapshot();
    if std::env::var_os("FASTGATE_WRITE_GOLDEN").is_some() {
        std::fs::create_dir_all(path.parent().expect("folder")).expect("snapshot folder");
        std::fs::write(&path, &now).expect("write the snapshot");
        return;
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_else(|why| {
        panic!(
            "no argv snapshot for a manager with these facts ({}): {why}. Record it on unchanged \
             code with FASTGATE_WRITE_GOLDEN=1",
            path.display()
        )
    });
    assert!(
        committed == now,
        "the words sent to the user manager changed from {}:\n{now}",
        path.display()
    );
}

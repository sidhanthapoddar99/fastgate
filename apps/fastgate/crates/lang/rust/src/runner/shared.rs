//! One Cargo build that the targets of a group share within one run. The first target to reach it
//! runs Cargo and keeps what Cargo printed beside Cargo's own outputs. Each later target of the
//! same run reads that back instead of calling Cargo again, as long as every executable Cargo
//! named is still the file it was. Anything unsure runs Cargo again.
//!
//! The record is keyed by the run's own ID, which every worker of one run shares and no other run
//! has, even one started inside the same queue lease, and by the exact command, folder, wrapper,
//! configured variables and the variables Cargo and rustc read from the process. So a record never
//! crosses runs or settings: a later run always asks Cargo, which sees every source edit.

use super::cargo::capture;
use fastgate_exec::process::capture::MAX_OUTPUT;
use fastgate_run::contract::RunCtx;
use fastgate_run::process::{Captured, Ended};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// The folder beside Cargo's outputs that holds the records.
const FOLDER: &str = ".fastgate-build-once";
/// A record older than this belongs to a run that has ended.
const STALE: Duration = Duration::from_secs(24 * 60 * 60);
/// How often a target waiting for another target's build looks again.
const POLL: Duration = Duration::from_millis(50);

#[derive(Serialize, Deserialize)]
struct Record {
    argv: Vec<String>,
    exit: Option<i32>,
    stdout: String,
    stderr: String,
    /// Each executable Cargo named, with its identity when the build ended.
    files: BTreeMap<PathBuf, Value>,
}

/// Cargo's output for `argv`: read back from an earlier target of this run when it is still sure,
/// else from a new Cargo call, which the next target of the run can read back. `outputs` is the
/// folder Cargo writes to.
pub(super) fn build(
    ctx: &RunCtx<'_>,
    argv: &[String],
    outputs: &Path,
    deadline: Instant,
) -> fastgate_diag::Result<Captured> {
    if ctx.invocation.is_empty() {
        return fresh(ctx, argv, deadline);
    }
    let folder = outputs.join(FOLDER);
    if fastgate_base::fs::atomic::private_dir_builder()
        .recursive(true)
        .create(&folder)
        .is_err()
    {
        return fresh(ctx, argv, deadline);
    }
    let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
    let process = cargo_variables(std::env::vars_os(), |name| {
        ctx.launcher.configured_environment(name)
    });
    let name = key(
        ctx.invocation,
        cwd,
        argv,
        &ctx.run.wrap,
        &ctx.run.env,
        &process,
    );
    let Some(_held) = hold(ctx, &folder.join(format!("{name}.lock")), deadline)? else {
        return fresh(ctx, argv, deadline);
    };
    let path = folder.join(format!("{name}.json"));
    if let Some(captured) = read(&path, argv) {
        ctx.launcher
            .note("fastgate: reused this run's Cargo build of the target's group");
        return Ok(captured);
    }
    let built = fresh(ctx, argv, deadline)?;
    if !built.end.killed {
        keep(&path, argv, &built);
        prune(&folder);
    }
    Ok(built)
}

fn fresh(ctx: &RunCtx<'_>, argv: &[String], deadline: Instant) -> fastgate_diag::Result<Captured> {
    capture(ctx, argv, deadline, MAX_OUTPUT)
}

/// Waits for the record's lock until the target's own deadline; `None` when the lock file cannot
/// be opened, so the target builds without sharing.
fn hold(
    ctx: &RunCtx<'_>,
    path: &Path,
    deadline: Instant,
) -> fastgate_diag::Result<Option<fastgate_base::fs::flock::FileLock>> {
    use fastgate_base::fs::flock::{FileLock, open_lock_file};
    loop {
        let Ok(file) = open_lock_file(path) else {
            return Ok(None);
        };
        match FileLock::try_exclusive(file) {
            Ok(held) => return Ok(Some(held)),
            Err(std::fs::TryLockError::WouldBlock) => {}
            Err(std::fs::TryLockError::Error(_)) => return Ok(None),
        }
        let wait = super::remaining(ctx, deadline)?;
        std::thread::sleep(POLL.min(wait));
    }
}

/// The record's name: the run and everything that makes Cargo build something else.
fn key(
    invocation: &str,
    cwd: &Path,
    argv: &[String],
    wrap: &[String],
    configured: &BTreeMap<String, String>,
    process: &BTreeMap<OsString, OsString>,
) -> String {
    let mut digest = Sha256::new();
    let mut field = |bytes: &[u8]| {
        digest.update((bytes.len() as u64).to_le_bytes());
        digest.update(bytes);
    };
    field(invocation.as_bytes());
    field(cwd.as_os_str().as_encoded_bytes());
    for words in [argv, wrap] {
        field(&(words.len() as u64).to_le_bytes());
        for word in words {
            field(word.as_bytes());
        }
    }
    field(&(configured.len() as u64).to_le_bytes());
    for (name, value) in configured {
        field(name.as_bytes());
        field(value.as_bytes());
    }
    field(&(process.len() as u64).to_le_bytes());
    for (name, value) in process {
        field(name.as_encoded_bytes());
        field(value.as_encoded_bytes());
    }
    let hash = digest.finalize();
    fastgate_base::hex::encode(&hash[..16])
}

/// The variables Cargo, rustc and rustup read, with the value Cargo gets: the target's own when it
/// sets one, else the process's. The width variables are left out, because they change how many
/// jobs Cargo runs and never what it builds, and each worker of a run has its own.
fn cargo_variables<'a>(
    process: impl Iterator<Item = (OsString, OsString)>,
    own: impl Fn(&str) -> Option<&'a str>,
) -> BTreeMap<OsString, OsString> {
    process
        .filter(|(name, _)| {
            name.to_str().is_none_or(|name| {
                (name.starts_with("CARGO") || name.starts_with("RUST") || name == "PATH")
                    && !fastgate_base::env::TOOL_WIDTH_ENV_NAMES.contains(&name)
            })
        })
        .map(|(name, value)| {
            let value = name.to_str().and_then(&own).map_or(value, OsString::from);
            (name, value)
        })
        .collect()
}

/// The record at `path`, when it was made for `argv` and every executable it names is unchanged.
fn read(path: &Path, argv: &[String]) -> Option<Captured> {
    let bytes = fastgate_base::fs::regular::read(path, 3 * MAX_OUTPUT).ok()??;
    let record: Record = serde_json::from_slice(&bytes).ok()?;
    if record.argv != argv || record.files != stamps(&record.stdout)? {
        return None;
    }
    Some(Captured {
        end: Ended {
            exit: record.exit,
            signal: None,
            killed: false,
            wall: Duration::ZERO,
        },
        stdout: record.stdout.into_bytes(),
        stderr: record.stderr.into_bytes(),
    })
}

/// Keeps a finished build for the run's later targets. A build that cannot be kept is only not
/// shared, so every fault here is dropped.
fn keep(path: &Path, argv: &[String], captured: &Captured) {
    let Ok(stdout) = String::from_utf8(captured.stdout.clone()) else {
        return;
    };
    let Some(files) = stamps(&stdout) else {
        return;
    };
    let record = Record {
        argv: argv.to_vec(),
        exit: captured.end.exit,
        stderr: String::from_utf8_lossy(&captured.stderr).into_owned(),
        stdout,
        files,
    };
    if let Ok(bytes) = serde_json::to_vec(&record) {
        let _ = fastgate_base::fs::atomic::write(path, &bytes);
    }
}

/// The identity of every executable Cargo's messages name, or `None` when one cannot be read.
fn stamps(stdout: &str) -> Option<BTreeMap<PathBuf, Value>> {
    let mut files = BTreeMap::new();
    for line in stdout.lines().filter(|line| !line.is_empty()) {
        let message: Value = serde_json::from_str(line).ok()?;
        if message["reason"] != "compiler-artifact" {
            continue;
        }
        let Some(executable) = message["executable"].as_str() else {
            continue;
        };
        let path = PathBuf::from(executable);
        let meta = std::fs::symlink_metadata(&path).ok()?;
        let identity = fastgate_base::fs::inspect::Identity::from_path(&path, &meta).ok()?;
        files.insert(path, serde_json::to_value(identity).ok()?);
    }
    Some(files)
}

/// Removes the records and locks of runs that ended long ago.
fn prune(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > STALE);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variables(pairs: &[(&str, &str)]) -> BTreeMap<OsString, OsString> {
        cargo_variables(
            pairs
                .iter()
                .map(|(name, value)| (OsString::from(name), OsString::from(value))),
            |_| None,
        )
    }

    fn named(invocation: &str, process: &BTreeMap<OsString, OsString>) -> String {
        let argv = vec!["cargo".to_owned(), "test".to_owned()];
        key(
            invocation,
            Path::new("/work"),
            &argv,
            &[],
            &BTreeMap::new(),
            process,
        )
    }

    #[test]
    fn two_runs_in_one_lease_never_share_a_record() {
        let process = variables(&[("FASTGATE_LEASE", "outer")]);
        assert_eq!(named("run-1", &process), named("run-1", &process));
        assert_ne!(named("run-1", &process), named("run-2", &process));
    }

    #[test]
    fn the_variables_cargo_reads_change_the_record_and_the_width_does_not() {
        let base = named("run", &variables(&[("RUSTFLAGS", "-C opt-level=1")]));
        for changed in [
            [("RUSTFLAGS", "-C opt-level=2"), ("LANG", "C")],
            [
                ("RUSTFLAGS", "-C opt-level=1"),
                ("RUSTUP_TOOLCHAIN", "1.0.0"),
            ],
            [
                ("RUSTFLAGS", "-C opt-level=1"),
                ("CARGO_PROFILE_DEV_DEBUG", "0"),
            ],
            [("RUSTFLAGS", "-C opt-level=1"), ("PATH", "/other")],
        ] {
            assert_ne!(base, named("run", &variables(&changed)), "{changed:?}");
        }
        for same in [
            [("RUSTFLAGS", "-C opt-level=1"), ("CARGO_BUILD_JOBS", "3")],
            [("RUSTFLAGS", "-C opt-level=1"), ("RUST_TEST_THREADS", "3")],
            [
                ("RUSTFLAGS", "-C opt-level=1"),
                ("FASTGATE_LEASE_THREADS", "3"),
            ],
        ] {
            assert_eq!(base, named("run", &variables(&same)), "{same:?}");
        }
    }

    #[test]
    fn a_variable_the_target_sets_stands_in_for_the_process_value() {
        let process = [(OsString::from("RUSTFLAGS"), OsString::from("process"))];
        let own = cargo_variables(process.into_iter(), |name| {
            (name == "RUSTFLAGS").then_some("configured")
        });
        assert_eq!(own[&OsString::from("RUSTFLAGS")], "configured");
    }
}

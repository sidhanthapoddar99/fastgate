//! Cargo calls that the targets of one run share. The first target to reach one runs Cargo and
//! keeps what Cargo printed in a record. Each later target of the same run reads that back instead
//! of calling Cargo again, as long as every file the record names is still the file it was.
//! Anything unsure runs Cargo again.
//!
//! Two calls are shared: a group's one test build, whose record sits beside Cargo's own outputs
//! and names every executable Cargo made, and `cargo metadata`, whose record sits in the run's own
//! folder and names every manifest Cargo read.
//!
//! A record is keyed by the run's own ID, which every worker of one run shares and no other run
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

/// The folder beside Cargo's outputs that holds the build records.
const FOLDER: &str = ".fastgate-build-once";
/// The folder in the run's own folder that holds the metadata records. A target's name never
/// starts with a dot, so it never meets a target's own folder.
const METADATA: &str = ".fastgate-cargo-metadata";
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

/// One shared Cargo call: where its record goes, the files that must be unchanged before the
/// record is read back, which results are kept, and what the target's log says on a reuse.
struct Shared<'a> {
    folder: PathBuf,
    argv: &'a [String],
    /// Variables for this call alone, such as the width; never part of the record's key.
    env: &'a [(String, String)],
    stamps: fn(&str) -> Option<BTreeMap<PathBuf, Value>>,
    keeps: fn(&Captured) -> bool,
    reused: Option<&'static str>,
    prune: bool,
}

/// Cargo's build output for `argv`: read back from an earlier target of this run when it is still
/// sure, else from a new Cargo call with `env` added, which the next target of the run can read
/// back. `outputs` is the folder Cargo writes to.
pub(super) fn build(
    ctx: &RunCtx<'_>,
    argv: &[String],
    env: &[(String, String)],
    outputs: &Path,
    deadline: Instant,
) -> fastgate_diag::Result<Captured> {
    let call = Shared {
        folder: outputs.join(FOLDER),
        argv,
        env,
        stamps: executables,
        keeps: |built| !built.end.killed,
        reused: Some("fastgate: reused this run's Cargo build of the target's group"),
        prune: true,
    };
    shared(ctx, &call, deadline)
}

/// Cargo's metadata answer for `argv`: read back from an earlier target of this run while every
/// manifest it names is unchanged, else from a new call. Only an answer Cargo gave in full is
/// kept, so a target never inherits another target's failed call. The record sits in the run's
/// own folder, which holds every target's own folder.
pub(super) fn metadata(
    ctx: &RunCtx<'_>,
    argv: &[String],
    deadline: Instant,
) -> fastgate_diag::Result<Captured> {
    let Some(run) = ctx.folder.path().parent() else {
        return fresh(ctx, argv, &[], deadline);
    };
    let call = Shared {
        folder: run.join(METADATA),
        argv,
        env: &[],
        stamps: manifests,
        keeps: |answer| answer.end.exit == Some(0) && !answer.end.killed,
        reused: None,
        prune: false,
    };
    shared(ctx, &call, deadline)
}

fn shared(
    ctx: &RunCtx<'_>,
    call: &Shared<'_>,
    deadline: Instant,
) -> fastgate_diag::Result<Captured> {
    let argv = call.argv;
    if ctx.invocation.is_empty() {
        return fresh(ctx, argv, call.env, deadline);
    }
    let folder = &call.folder;
    if fastgate_base::fs::atomic::private_dir_builder()
        .recursive(true)
        .create(folder)
        .is_err()
    {
        return fresh(ctx, argv, call.env, deadline);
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
        return fresh(ctx, argv, call.env, deadline);
    };
    let path = folder.join(format!("{name}.json"));
    if let Some(captured) = read(&path, argv, call.stamps) {
        if let Some(note) = call.reused {
            ctx.launcher.note(note);
        }
        return Ok(captured);
    }
    let made = fresh(ctx, argv, call.env, deadline)?;
    if (call.keeps)(&made) {
        keep(&path, argv, &made, call.stamps);
        if call.prune {
            prune(folder);
        }
    }
    Ok(made)
}

fn fresh(
    ctx: &RunCtx<'_>,
    argv: &[String],
    env: &[(String, String)],
    deadline: Instant,
) -> fastgate_diag::Result<Captured> {
    capture(ctx, argv, env, deadline, MAX_OUTPUT)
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

/// The record at `path`, when it was made for `argv` and every file it names is unchanged.
fn read(
    path: &Path,
    argv: &[String],
    stamps: fn(&str) -> Option<BTreeMap<PathBuf, Value>>,
) -> Option<Captured> {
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

/// Keeps a finished call for the run's later targets. A call that cannot be kept is only not
/// shared, so every fault here is dropped.
fn keep(
    path: &Path,
    argv: &[String],
    captured: &Captured,
    stamps: fn(&str) -> Option<BTreeMap<PathBuf, Value>>,
) {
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

/// The identity of every executable Cargo's build messages name, or `None` when one cannot be read.
fn executables(stdout: &str) -> Option<BTreeMap<PathBuf, Value>> {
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
        let identity = identity(&path)?;
        files.insert(path, identity);
    }
    Some(files)
}

/// The identity of the workspace manifest and of every package manifest Cargo's metadata names,
/// or `None` when the answer or one manifest cannot be read.
fn manifests(stdout: &str) -> Option<BTreeMap<PathBuf, Value>> {
    #[derive(Deserialize)]
    struct Answer {
        workspace_root: PathBuf,
        packages: Vec<Package>,
    }
    #[derive(Deserialize)]
    struct Package {
        manifest_path: PathBuf,
    }
    let answer: Answer = serde_json::from_str(stdout).ok()?;
    std::iter::once(answer.workspace_root.join("Cargo.toml"))
        .chain(
            answer
                .packages
                .into_iter()
                .map(|package| package.manifest_path),
        )
        .map(|path| identity(&path).map(|identity| (path, identity)))
        .collect()
}

fn identity(path: &Path) -> Option<Value> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let identity = fastgate_base::fs::inspect::Identity::from_path(path, &meta).ok()?;
    serde_json::to_value(identity).ok()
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

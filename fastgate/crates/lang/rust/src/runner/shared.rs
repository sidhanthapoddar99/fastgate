//! Cargo calls that the targets of one run share. The first target to reach one runs Cargo and
//! keeps what Cargo printed in a record. Each later target of the same run reads that back instead
//! of calling Cargo again, as long as every file the record names is still the file it was.
//! Anything unsure runs Cargo again.
//!
//! Two calls are shared: a group's one test build, whose record names every executable Cargo made,
//! and `cargo metadata`, whose record names every manifest Cargo read. Both sit in the run's own
//! folder, which ends with the run.
//!
//! A record is keyed by the run's own ID, which every worker of one run shares and no other run
//! has, even one started inside the same queue lease, and by the exact command, folder, build
//! folder, wrapper, configured variables and the variables Cargo and rustc read from the process.
//! So a record never crosses runs or settings: a later run always builds through Cargo, which sees
//! every source edit. Only a metadata answer reaches later runs, through [`kept`], which proves it anew.
//!
//! The run can also fund a target's builds with the threads of the targets that wait for them, as
//! [`funding`] says.

pub(super) mod funding;
mod kept;

use super::cargo::{GuardedBuild, Stream, capture_streamed, guarded_build};
use super::pool::slots::Member;
use crate::jobs::Funding;
use crate::metadata::{proof, runner::Metadata};
use crate::stale_guard::ObservedInputs;
use fastgate_base::fs::flock::FileLock;
use fastgate_diag::StaleBuildGuard;
use fastgate_exec::process::capture::MAX_OUTPUT;
use fastgate_exec::process::drain::Watch;
use fastgate_run::contract::{BuilderCompiler, RunCtx, SharedBuild};
use fastgate_run::process::{Captured, Ended};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The folders in the run's own folder that hold the build records and the metadata records. A
/// target's name never starts with a dot, so neither meets a target's own folder.
const FOLDER: &str = ".fastgate-build-once";
const METADATA: &str = ".fastgate-cargo-metadata";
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
    /// The compiler version answer the builder used, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    compiler: Option<String>,
    /// What the stale-build guard rebuilt during this build, when it fired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stale_guard: Option<StaleBuildGuard>,
    /// First-party inputs observed per canonical package root during this build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed_inputs: Option<ObservedInputs>,
}

/// A shared Cargo call, and whether this target used another target's build.
pub(super) struct Built {
    pub made: GuardedBuild,
    pub shared_build: Option<SharedBuild>,
    /// Whether the answer was read back from an earlier target's record, not made by this call.
    pub recorded: bool,
}

/// Builds the extra-env list for `CARGO_INCREMENTAL` when fastgate overrides incremental mode.
pub(super) fn incremental_env_pair(value: Option<&'static str>) -> Vec<(String, String)> {
    value
        .map(|val| vec![("CARGO_INCREMENTAL".to_owned(), val.to_owned())])
        .unwrap_or_default()
}

/// One shared Cargo call: where its record goes, the files that must be unchanged before the
/// record is read back, and which results are kept.
struct Shared<'a> {
    folder: PathBuf,
    /// The canonical build folder of a build, which two builds of one run never share.
    build: Option<PathBuf>,
    argv: &'a [String],
    extra_env: &'a [(String, String)],
    /// How the run funds this call's compiler jobs; never part of the record's key.
    funding: Option<&'a Funding>,
    stamps: fn(&str) -> Option<BTreeMap<PathBuf, Value>>,
    keeps: fn(&Captured) -> bool,
    /// Present for guarded test builds (metadata, target_dir, build_dir, shared compiler cell).
    guard: Option<(
        &'a Metadata,
        &'a Path,
        &'a Path,
        &'a std::sync::OnceLock<crate::toolchain::CompilerStamp>,
    )>,
}

/// Cargo's build output for `argv`: read back from an earlier target of this run when it is still
/// sure, else from a new Cargo call as wide as `funding` funds it, which the next target of the
/// run can read back. `outputs` is `(target_dir, build_dir)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn build(
    ctx: &RunCtx<'_>,
    argv: &[String],
    extra_env: &[(String, String)],
    funding: Option<&Funding>,
    metadata: &Metadata,
    (target_dir, build_dir): (&Path, &Path),
    compiler_cell: &std::sync::OnceLock<crate::toolchain::CompilerStamp>,
    (member, stream): (&Member, Option<&Stream<'_>>),
    deadline: Instant,
) -> fastgate_diag::Result<Built> {
    let call = Shared {
        folder: ctx.invocation_folder.path().join(FOLDER),
        build: Some(canonical_or_named(build_dir)),
        argv,
        extra_env,
        funding,
        stamps: executables,
        keeps: |built| !built.end.killed,
        guard: Some((metadata, target_dir, build_dir, compiler_cell)),
    };
    shared(ctx, &call, (Some(member), stream), deadline)
}

/// Cargo's metadata answer for `argv`: the one an earlier run kept while a new call would say the
/// same, else [`this_run`]'s, which later runs may then take.
pub(super) fn metadata(
    ctx: &RunCtx<'_>,
    argv: &[String],
    deadline: Instant,
) -> fastgate_diag::Result<Captured> {
    let question = kept::question(ctx, argv, deadline);
    if let Some(answer) = question.as_ref().and_then(kept::recalled) {
        return Ok(answer);
    }
    let answer = this_run(ctx, argv, deadline)?;
    // Only a call made after the question shows what Cargo says of the files the question saw.
    if let Some(question) = question.as_ref().filter(|_| !answer.recorded) {
        kept::remember(question, &answer.made.captured);
    }
    Ok(answer.made.captured)
}

/// Cargo's metadata answer for `argv`: read back from an earlier target of this run while every
/// manifest it names is unchanged, else from a new call. Only an answer Cargo gave in full is
/// kept, so a target never inherits another target's failed call. The record sits in the run's
/// own folder, which holds every target's own folder.
fn this_run(ctx: &RunCtx<'_>, argv: &[String], deadline: Instant) -> fastgate_diag::Result<Built> {
    let Some(run) = ctx.folder.path().parent() else {
        let made = fresh(
            ctx,
            argv,
            &[],
            (None, None),
            (None, None),
            None,
            false,
            deadline,
        )?;
        return Ok(Built {
            made,
            shared_build: None,
            recorded: false,
        });
    };
    let call = Shared {
        folder: run.join(METADATA),
        build: None,
        argv,
        extra_env: &[],
        funding: None,
        stamps: manifests,
        keeps: |answer| answer.end.exit == Some(0) && !answer.end.killed,
        guard: None,
    };
    shared(ctx, &call, (None, None), deadline)
}

/// `call`, shared through its record. `member` is the target's place in the run's case pool, whose
/// slots are lent while another target makes the record; `stream` sees Cargo's output as it comes.
fn shared(
    ctx: &RunCtx<'_>,
    call: &Shared<'_>,
    (member, stream): (Option<&Member>, Option<&Stream<'_>>),
    deadline: Instant,
) -> fastgate_diag::Result<Built> {
    let argv = call.argv;
    let is_build = call.guard.is_some();
    // A call no record can hold runs Cargo for this target alone.
    let unshared = || {
        let funding = (call.funding, None);
        fresh(
            ctx,
            argv,
            call.extra_env,
            funding,
            (member, stream),
            call.guard,
            false,
            deadline,
        )
        .map(|made| Built {
            made,
            shared_build: None,
            recorded: false,
        })
    };
    if ctx.invocation.is_empty() {
        return unshared();
    }
    let folder = &call.folder;
    if fastgate_base::fs::atomic::private_dir_builder()
        .recursive(true)
        .create(folder)
        .is_err()
    {
        return unshared();
    }
    let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
    let process = process_variables(ctx, call.extra_env);
    let mut configured = ctx.run.env.clone();
    for (k, v) in call.extra_env {
        configured.insert(k.clone(), v.clone());
    }
    let name = key(
        ctx.invocation,
        (cwd, call.build.as_deref().unwrap_or(Path::new(""))),
        argv,
        &ctx.run.wrap,
        &configured,
        &process,
    );
    let live = folder.join(format!("{name}.live"));
    let mut tail = stream.map(|stream| Tail::new(&live, &stream.watch));
    let lock = folder.join(format!("{name}.lock"));
    // A target follows its group's one build while it waits for it and while it builds it.
    let _following = match member {
        Some(member) => funding::follow(ctx, call.funding, member, &name, deadline)?,
        None => None,
    };
    // A follower's threads fund its group's build, which counts them as idle, so it lends no slot
    // while it waits: a borrower's case on one would run beside the compiler job it funds.
    let lends = if _following.is_some() { None } else { member };
    let Some(_held) = hold(ctx, &lock, lends, tail.as_mut(), deadline)? else {
        return unshared();
    };
    let followed_live = tail.as_ref().is_some_and(|tail| tail.read > 0);
    let path = folder.join(format!("{name}.json"));
    let cached = {
        let _record =
            is_build.then(|| fastgate_base::trace::target_span("build_record", ctx.target));
        read(&path, argv, call.stamps)
    };
    if let Some(cached) = cached {
        if is_build {
            ctx.launcher
                .note("fastgate: reused this run's Cargo build of the target's group");
        }
        return Ok(Built {
            shared_build: is_build.then(|| SharedBuild {
                compiler: cached.compiler.clone(),
            }),
            made: cached,
            recorded: true,
        });
    }
    let shown = stream.map(|stream| Stream {
        watch: copied(&live, &stream.watch),
        quiet: stream.quiet,
    });
    let funding = (call.funding, Some(name.as_str()));
    let made = fresh(
        ctx,
        argv,
        call.extra_env,
        funding,
        (member, shown.as_ref()),
        call.guard,
        followed_live,
        deadline,
    );
    if shown.is_some() {
        let _ = std::fs::remove_file(&live);
    }
    let made = made?;
    if (call.keeps)(&made.captured) {
        let _record =
            is_build.then(|| fastgate_base::trace::target_span("build_record", ctx.target));
        keep(&path, argv, &made, call.stamps);
    }
    Ok(Built {
        made,
        shared_build: (is_build && followed_live).then_some(SharedBuild { compiler: None }),
        recorded: false,
    })
}

/// `stream`, with each piece also appended to the live copy at `live` that the run's other
/// targets of the group follow while they wait. A copy that cannot be written only leaves them
/// to start after the build.
fn copied(live: &Path, stream: &Watch) -> Watch {
    let file = fastgate_base::fs::flock::open_lock_file(live)
        .and_then(|file| file.set_len(0).map(|()| file))
        .ok();
    let stream = std::sync::Arc::clone(stream);
    std::sync::Arc::new(move |piece: &[u8]| {
        stream(piece);
        if let Some(mut file) = file.as_ref() {
            let _ = std::io::Write::write_all(&mut file, piece);
        }
    })
}

/// The live copy of another target's Cargo output, read as it grows.
pub(super) struct Tail<'w> {
    path: std::path::PathBuf,
    stream: &'w Watch,
    file: Option<std::fs::File>,
    read: u64,
    lost: bool,
}

impl<'w> Tail<'w> {
    fn new(path: &Path, stream: &'w Watch) -> Self {
        Self {
            path: path.to_owned(),
            stream,
            file: None,
            read: 0,
            lost: false,
        }
    }

    /// Shows the stream what the copy gained since the last look. A copy that shrank was begun
    /// again by a new build, so the tail stops: the build's record still decides.
    fn follow(&mut self) {
        use std::io::{Read, Seek, SeekFrom};
        if self.lost {
            return;
        }
        if self.file.is_none() {
            self.file = std::fs::File::open(&self.path).ok();
        }
        let Some(file) = self.file.as_mut() else {
            return;
        };
        let Ok(length) = file.metadata().map(|meta| meta.len()) else {
            return;
        };
        if length < self.read {
            self.lost = true;
            return;
        }
        let mut piece = Vec::new();
        let grown = file
            .seek(SeekFrom::Start(self.read))
            .and_then(|_| file.take(length - self.read).read_to_end(&mut piece));
        if grown.is_ok() && !piece.is_empty() {
            self.read += piece.len() as u64;
            (self.stream)(&piece);
        }
    }
}

/// A new Cargo call for `argv`, as wide as `funding` funds it. When `guard` is `Some`, runs under
/// the stale-build guard and counts time in the target's build phase.
#[allow(clippy::too_many_arguments)]
fn fresh(
    ctx: &RunCtx<'_>,
    argv: &[String],
    extra_env: &[(String, String)],
    funding: (Option<&Funding>, Option<&str>),
    (member, stream): (Option<&Member>, Option<&Stream<'_>>),
    guard: Option<(
        &Metadata,
        &Path,
        &Path,
        &std::sync::OnceLock<crate::toolchain::CompilerStamp>,
    )>,
    followed_live: bool,
    deadline: Instant,
) -> fastgate_diag::Result<super::cargo::GuardedBuild> {
    if let Some((metadata, target_dir, build_dir, compiler_cell)) = guard {
        return guarded_build(
            ctx,
            argv,
            extra_env,
            funding,
            (member, stream),
            (metadata, (target_dir, build_dir)),
            compiler_cell,
            followed_live,
            deadline,
        );
    }
    let funded = match member {
        Some(member) => funding::fund(ctx, funding, member, deadline)?,
        None => funding::Funded::own(),
    };
    let captured = capture_streamed(ctx, argv, extra_env, funded, deadline, MAX_OUTPUT, stream)?;
    Ok(GuardedBuild {
        captured,
        compiler: None,
        stale_guard: None,
        observed_inputs: None,
    })
}

/// Waits for the lock of a record or of a build folder's retries until the target's own deadline;
/// `None` when the lock file cannot be opened, so the target builds without it. While another
/// target holds it, a pool member's test slots are lent to the run, and they are taken back before
/// it goes on, because its cases run on them without another look.
pub(super) fn hold(
    ctx: &RunCtx<'_>,
    path: &Path,
    member: Option<&Member>,
    tail: Option<&mut Tail<'_>>,
    deadline: Instant,
) -> fastgate_diag::Result<Option<FileLock>> {
    let held = wait_for(ctx, path, member, tail, deadline);
    if let Some(member) = member {
        member.reclaim();
        if !member.take_all() {
            super::remaining(ctx, deadline)?;
            return Err(super::incomplete(
                ctx,
                "could not take back the target's own test slots",
            ));
        }
    }
    held
}

/// Waits for the lock at `path` until the target's own deadline, lending `member`'s slots and
/// following `tail` meanwhile; `None` when the lock file cannot be opened.
pub(super) fn wait_for(
    ctx: &RunCtx<'_>,
    path: &Path,
    member: Option<&Member>,
    mut tail: Option<&mut Tail<'_>>,
    deadline: Instant,
) -> fastgate_diag::Result<Option<FileLock>> {
    use fastgate_base::fs::flock::open_lock_file;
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
        if let Some(member) = member {
            member.give_all();
        }
        if let Some(tail) = tail.as_deref_mut() {
            tail.follow();
        }
        fastgate_base::trace::record_poll_wakeup();
        std::thread::sleep(POLL.min(wait));
    }
}

/// A record's name: what it belongs to, such as one run, and everything that makes Cargo build
/// something else, its folder and build folder among them.
pub(crate) fn key(
    owner: &str,
    (cwd, build): (&Path, &Path),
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
    field(owner.as_bytes());
    field(cwd.as_os_str().as_encoded_bytes());
    field(build.as_os_str().as_encoded_bytes());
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

/// [`cargo_variables`] of a call this process starts with `extra_env`.
pub(super) fn process_variables(
    ctx: &RunCtx<'_>,
    extra_env: &[(String, String)],
) -> BTreeMap<OsString, OsString> {
    cargo_variables(std::env::vars_os(), |name| {
        extra_env
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .or_else(|| ctx.launcher.configured_environment(name))
    })
}

/// The variables Cargo, rustc and rustup read, with the value Cargo gets: the target's own when it
/// sets one, else the process's. The width variables are left out, because they change how many
/// jobs Cargo runs and never what it builds, and each worker of a run has its own.
pub(crate) fn cargo_variables<'a>(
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
) -> Option<GuardedBuild> {
    let bytes = fastgate_base::fs::regular::read(path, 3 * MAX_OUTPUT).ok()??;
    let record: Record = serde_json::from_slice(&bytes).ok()?;
    if record.argv != argv || record.files != stamps(&record.stdout)? {
        return None;
    }
    Some(GuardedBuild {
        captured: Captured {
            end: Ended {
                exit: record.exit,
                signal: None,
                killed: false,
                wall: Duration::ZERO,
            },
            stdout: record.stdout.into_bytes(),
            stderr: record.stderr.into_bytes(),
        },
        compiler: record.compiler,
        stale_guard: record.stale_guard,
        observed_inputs: record.observed_inputs,
    })
}

/// Keeps a finished call for the run's later targets. A call that cannot be kept is only not
/// shared, so every fault here is dropped.
fn keep(
    path: &Path,
    argv: &[String],
    made: &GuardedBuild,
    stamps: fn(&str) -> Option<BTreeMap<PathBuf, Value>>,
) {
    let Ok(stdout) = String::from_utf8(made.captured.stdout.clone()) else {
        return;
    };
    let Some(files) = stamps(&stdout) else {
        return;
    };
    let record = Record {
        argv: argv.to_vec(),
        exit: made.captured.end.exit,
        stderr: String::from_utf8_lossy(&made.captured.stderr).into_owned(),
        stdout,
        files,
        compiler: made.compiler.clone(),
        stale_guard: made.stale_guard.clone(),
        observed_inputs: made.observed_inputs.clone(),
    };
    if let Ok(bytes) = serde_json::to_vec(&record) {
        let _ = fastgate_base::fs::atomic::write_unflushed(path, &bytes);
    }
}

/// The compiler's host target triple from `rustc -vV`, reusing `compiler_cell` so a run never
/// starts `rustc -vV` twice.
pub(super) fn host_triple(
    ctx: &RunCtx<'_>,
    compiler_cell: &std::sync::OnceLock<crate::toolchain::CompilerStamp>,
) -> Option<String> {
    let stamp = compiler_cell.get_or_init(|| resolve_compiler(ctx, false));
    stamp.version.as_deref()?.lines().find_map(|line| {
        line.strip_prefix("host:")
            .map(str::trim)
            .filter(|host| !host.is_empty())
            .map(str::to_owned)
    })
}

/// Resolves Cargo's effective compiler (`RUSTC`, `CARGO_BUILD_RUSTC`, `build.rustc` in Cargo's
/// config merge order, else `rustc` on PATH) and active wrapper identities once before a build,
/// reusing the verdict cache's `rustc -vV` answer when it asked the exact same compiler.
pub(super) fn resolve_compiler(
    ctx: &RunCtx<'_>,
    followed_live: bool,
) -> crate::toolchain::CompilerStamp {
    let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
    let known = match ctx.builder_compiler {
        BuilderCompiler::Known(answer) => Some(answer),
        BuilderCompiler::Probe | BuilderCompiler::Skip => None,
    };
    if followed_live && known.is_none() {
        return crate::toolchain::CompilerStamp::default();
    }
    let extra_env: Vec<(String, String)> = ctx
        .run
        .env
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    crate::toolchain::resolve_cargo_compiler(
        cwd,
        |name| ctx.launcher.variable_os(name),
        &extra_env,
        known,
    )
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

/// The manifests that the metadata answer `stdout` rests on. A test file that appears during the
/// run does not end the answer: the run's one build left the file out, so the later targets judge
/// that build by the list it was made from, and keep no pass because their list changed.
fn manifests(stdout: &str) -> Option<BTreeMap<PathBuf, Value>> {
    proof::manifests(&serde_json::from_str(stdout).ok()?, None)
}

fn identity(path: &Path) -> Option<Value> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let identity = fastgate_base::fs::inspect::Identity::from_path(path, &meta).ok()?;
    serde_json::to_value(identity).ok()
}

/// `folder` with its links resolved, or as far as it exists: a build folder may not exist before
/// its first build, and every worker of a run then names it alike.
fn canonical_or_named(folder: &Path) -> PathBuf {
    if let Ok(real) = fastgate_base::path::canonical(folder) {
        return real;
    }
    let parent = folder
        .parent()
        .and_then(|parent| fastgate_base::path::canonical(parent).ok());
    match (parent, folder.file_name()) {
        (Some(parent), Some(name)) => parent.join(name),
        _ => folder.to_owned(),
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
            (Path::new("/work"), Path::new("/work/target")),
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
    fn two_build_folders_in_one_run_never_share_a_record() {
        let argv = vec!["cargo".to_owned(), "test".to_owned()];
        let none = BTreeMap::new();
        let of = |build: &str| {
            let at = (Path::new("/work"), Path::new(build));
            key("run-1", at, &argv, &[], &BTreeMap::new(), &none)
        };
        assert_eq!(of("/work/target"), of("/work/target"));
        assert_ne!(of("/work/target"), of("/ram/work"));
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

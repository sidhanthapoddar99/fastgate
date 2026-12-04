//! A fresh Cargo build and its libtest inventory, observed as one closed launch.

mod cargo;
mod proof;

use super::{native, wire};
use crate::folder::Folder;
use fastgate_observe::ordinary::InputStamp;
use fastgate_observe::{QuestionLog, Trace};
use fastgate_process::deadline::MonotonicDeadline;
use fastgate_process::process::capture::{ByteBudget, MAX_OUTPUT, Session};
use nextest_runner::{ReportUuid, metadata::TestListSummary};
use proof::{Generation, Roots, Witness};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub(super) const COMMAND: &str = "__fastgate-rust-producer";
const CLAIM: &str = "claim.json";
const READY: &str = "inventory.json";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    generation: Generation,
    deadline: MonotonicDeadline,
    run_id: String,
    toolchain: cargo::Toolchain,
    workspace: PathBuf,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Prepared {
    pub(super) metadata: String,
    pub(super) messages: String,
    pub(super) inventory: TestListSummary,
    executables: Vec<Witness>,
}

pub(super) struct Product {
    pub(super) prepared: Prepared,
    pub(super) questions: Option<QuestionLog>,
    pub(super) started_unix_ns: i64,
    roots: Roots,
    executables: BTreeMap<PathBuf, Witness>,
}

impl Product {
    pub(super) fn check(&self, path: &Path) -> bool {
        self.questions.is_some()
            && self
                .executables
                .get(path)
                .is_some_and(|file| file.check(&self.roots))
    }

    pub(super) fn stamps(&self) -> Vec<InputStamp> {
        self.executables.values().map(Witness::stamp).collect()
    }

    pub(super) fn private_output<'a>(&self, path: &'a Path) -> Option<(u8, &'a Path)> {
        path.strip_prefix(self.roots.target())
            .map(|relative| (0, relative))
            .or_else(|_| {
                path.strip_prefix(self.roots.build())
                    .map(|relative| (1, relative))
            })
            .ok()
    }
}

/// Run the one producer under the scheduler's already admitted target scope.
pub(super) fn record(
    folder: &Folder,
    recording: &wire::RecordCases,
    cwd: &Path,
    run_id: ReportUuid,
    until: Instant,
) -> Result<Product, String> {
    let root = &recording.root;
    recording
        .directory
        .verify(root)
        .map_err(|why| why.to_string())?;
    let disk = recording.directory.reopen(root)?;
    let generation = Generation::claim(&disk)?;
    let roots = generation.open(&disk)?;
    let scratch = folder.claim_child("rust-producer")?;
    let toolchain = cargo::Toolchain::select(cwd, until)?;
    let request: wire::Request = wire::read(folder, wire::REQUEST)?;
    let workspace = request
        .cargo
        .producer_workspace(toolchain.cargo(), cwd, until)?;
    if !workspace.starts_with(root.canonicalize().map_err(|why| why.to_string())?) {
        return Err("the Rust producer workspace is outside the checkout".into());
    }
    let claim = Claim {
        generation,
        deadline: recording.deadline,
        run_id: run_id.to_string(),
        toolchain,
        workspace,
    };
    wire::write(&scratch, CLAIM, &claim)?;
    let start = launch(folder, &scratch, root, cwd, &claim, &roots)?;
    let prepared: Prepared = wire::read(&scratch, READY)?;
    let observed = start.questions.filter(|log| claim.toolchain.observed(log));
    let executables = validate(&roots, &prepared, observed.as_ref());
    if executables.is_empty() || observed.is_none() {
        return Err("the fresh Cargo build did not produce a complete executable proof".into());
    }
    Ok(Product {
        prepared,
        questions: observed,
        started_unix_ns: start.unix_ns,
        roots,
        executables,
    })
}

struct RecordedStart {
    unix_ns: i64,
    questions: Option<QuestionLog>,
}

fn launch(
    folder: &Folder,
    scratch: &Folder,
    root: &Path,
    cwd: &Path,
    claim: &Claim,
    roots: &Roots,
) -> Result<RecordedStart, String> {
    let until = claim
        .deadline
        .instant()
        .ok_or("invalid Rust producer deadline")?;
    let exe = std::env::current_exe().map_err(|why| why.to_string())?;
    let mut command = Command::new(exe);
    command.arg(COMMAND).arg(folder.path()).current_dir(cwd);
    let root = root.canonicalize().map_err(|why| why.to_string())?;
    let cwd = cwd.canonicalize().map_err(|why| why.to_string())?;
    let scratch = scratch
        .path()
        .canonicalize()
        .map_err(|why| why.to_string())?;
    let session = Session::in_lease_tree(|_| Ok(())).map_err(|why| format!("{why:?}"))?;
    let outputs = [roots.target().to_owned(), roots.build().to_owned()];
    let cargo = cargo::bookkeeping(&cwd, claim.toolchain.cargo())
        .map(|bookkeeping| bookkeeping.with_filesystem_paths(Some(&claim.workspace), &outputs));
    let mut trace = None;
    let mut unix_ns = 0;
    let mut recorder = |closed| {
        let recording = Trace::narrow_with_cargo(
            root.clone(),
            cwd.clone(),
            std::iter::once(scratch.clone())
                .chain(outputs.iter().cloned())
                .collect(),
            cargo.clone(),
            closed,
        )
        .map_err(|why| why.to_string())?;
        let prefix = recording.prefix();
        trace = Some(recording);
        unix_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|elapsed| i64::try_from(elapsed.as_nanos()).ok())
            .ok_or("the producer clock did not return a Unix timestamp")?;
        Ok(prefix)
    };
    let output = session
        .recorded(&mut recorder)
        .run_checked(
            &command,
            false,
            until.saturating_duration_since(Instant::now()),
            ByteBudget::new(MAX_OUTPUT),
            None,
        )
        .map_err(|why| format!("could not record Rust production: {why:?}"))?;
    if output.code != Some(0) {
        return Err(format!(
            "the recorded Rust producer exited {:?}: {}",
            output.code,
            output.stderr.trim()
        ));
    }
    let questions = trace.and_then(|trace| match trace.finish_narrow(output.code, until) {
        Ok(log) => Some(log),
        Err(why) => {
            eprintln!("Rust producer evidence refused: {why:?}");
            None
        }
    });
    Ok(RecordedStart { unix_ns, questions })
}

/// Reached only by the recorded process. The pathname is handed off by the scheduler, which
/// created both empty directories before giving Cargo either name.
pub(super) fn dispatch(path: &Path) -> Result<i32, String> {
    let folder = Folder::open_private(path)?;
    let request: wire::Request = wire::read(&folder, wire::REQUEST)?;
    let recording = request
        .case_recording
        .as_ref()
        .ok_or("Rust producer recording is disabled")?;
    let target_deadline = request
        .deadline
        .instant()
        .ok_or("invalid Rust producer deadline")?;
    let scratch = Folder::open_private(&folder.path().join("rust-producer"))?;
    let claim: Claim = wire::read(&scratch, CLAIM)?;
    let until = claim
        .deadline
        .instant()
        .filter(|deadline| {
            *deadline <= target_deadline && claim.deadline.stamp() == recording.deadline.stamp()
        })
        .ok_or("invalid Rust producer recorder deadline")?;
    let root = &recording.root;
    let disk = recording.directory.reopen(root)?;
    let roots = claim.generation.open(&disk)?;
    if !roots.pristine() {
        return Err("the Rust producer did not start from empty Cargo directories".into());
    }
    let cwd = std::env::current_dir().map_err(|why| why.to_string())?;
    if !crate::builds::seed::direct_compiler_supported(&cwd)? {
        return Err(
            "Rust producer evidence requires Cargo's own compiler without a wrapper".into(),
        );
    }
    if claim.toolchain != cargo::Toolchain::select(&cwd, until)? {
        return Err("the selected Cargo and rustc pair changed before production".into());
    }
    let run_id = claim
        .run_id
        .parse()
        .map_err(|why| format!("invalid Rust run ID: {why}"))?;
    let read = |bytes: Vec<u8>| String::from_utf8(bytes).map_err(|why| why.to_string());
    let metadata = read(request.cargo.producer_metadata(
        claim.toolchain.cargo(),
        roots.target(),
        roots.build(),
        until,
    )?)?;
    let reported: Workspace = serde_json::from_str(&metadata).map_err(|why| why.to_string())?;
    if reported.workspace_root != claim.workspace {
        return Err("recorded Cargo metadata disagrees with the workspace lockfile proof".into());
    }
    let messages = read(request.cargo.producer_binaries(
        claim.toolchain.cargo(),
        roots.target(),
        roots.build(),
        until,
    )?)?;
    let (inventory, executables) = native::discover(
        &folder,
        &request,
        &metadata,
        &messages,
        run_id,
        until,
        |paths| snapshot(root, &roots, &messages, paths, until),
    )?;
    let executables = if executables.iter().all(|file| file.check(&roots)) {
        executables
    } else {
        Vec::new()
    };
    wire::write(
        &scratch,
        READY,
        &Prepared {
            metadata,
            messages,
            inventory,
            executables,
        },
    )?;
    Ok(0)
}

#[derive(Deserialize)]
struct Workspace {
    workspace_root: PathBuf,
}

fn snapshot(
    root: &Path,
    roots: &Roots,
    messages: &str,
    paths: Vec<PathBuf>,
    until: Instant,
) -> Vec<Witness> {
    if !proof::fresh_messages(messages) {
        return Vec::new();
    }
    paths
        .into_iter()
        .map(|path| Witness::snapshot(root, roots, path, until))
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

fn validate(
    roots: &Roots,
    prepared: &Prepared,
    log: Option<&QuestionLog>,
) -> BTreeMap<PathBuf, Witness> {
    use nextest_runner::metadata::RustTestSuiteStatusSummary as Status;
    let Some(log) = log else {
        return BTreeMap::new();
    };
    let made = proof::made_in_trace(roots, log);
    let expected = prepared
        .inventory
        .rust_suites
        .values()
        .filter(|suite| suite.status == Status::LISTED);
    let all_outputs_proved = prepared
        .executables
        .iter()
        .all(|witness| made.created.contains(witness.path()) && witness.check(roots));
    if !all_outputs_proved
        || !expected.into_iter().all(|suite| {
            made.executed
                .contains(suite.binary.binary_path.as_std_path())
                && prepared
                    .executables
                    .iter()
                    .any(|witness| witness.path() == suite.binary.binary_path.as_std_path())
        })
    {
        eprintln!("Rust producer did not prove the full executable inventory");
        return BTreeMap::new();
    }
    prepared
        .executables
        .iter()
        .map(|witness| (witness.path().to_owned(), witness.clone()))
        .collect()
}

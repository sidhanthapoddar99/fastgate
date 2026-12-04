//! A fresh Cargo build and its libtest inventory, observed as one closed launch.

mod cargo;
mod discovery;
pub(super) mod proof;

use super::{native, wire};
use crate::contract::{RustCaseMode, RustDiscoveryExec, RustRuntimeDiscovery};
use crate::folder::Folder;
use fastgate_observe::ordinary::InputStamp;
use fastgate_observe::{IsolatedTrace, QuestionLog, RustCargoTraceSetup};
use fastgate_process::deadline::MonotonicDeadline;
use fastgate_process::process::capture::{
    ByteBudget, MAX_OUTPUT, RecorderGroup, Session, expected_streaming_launch_digest,
};
use nextest_runner::{ReportUuid, metadata::TestListSummary};
use proof::{Roots, Witness};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub(super) const COMMAND: &str = "__fastgate-rust-producer";
const CLAIM: &str = "claim.json";
const READY: &str = "inventory.json";
const PRODUCER: &str = "rust-producer";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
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
    discovery_children: Vec<(u32, PathBuf)>,
}

pub(super) struct Product {
    pub(super) prepared: Option<Prepared>,
    pub(super) mode: RustCaseMode,
    pub(super) questions: Option<QuestionLog>,
    pub(super) started_unix_ns: i64,
    pub(super) workspace: PathBuf,
    pub(super) discovery_execs: Vec<RustDiscoveryExec>,
    pub(super) runtime_discovery: Vec<RustRuntimeDiscovery>,
    roots: Roots,
    executables: BTreeMap<PathBuf, Witness>,
}

impl Product {
    pub(super) fn from_retired(
        roots: Roots,
        executables: BTreeMap<PathBuf, Witness>,
        workspace: PathBuf,
        started_unix_ns: i64,
        discovery: Vec<RustRuntimeDiscovery>,
    ) -> Self {
        Self {
            prepared: None,
            mode: RustCaseMode::RetiredExecutables,
            questions: None,
            started_unix_ns,
            workspace,
            discovery_execs: Vec::new(),
            runtime_discovery: discovery,
            roots,
            executables,
        }
    }

    pub(super) fn proved(&self) -> bool {
        match self.mode {
            RustCaseMode::TracedProducer => self.questions.is_some(),
            RustCaseMode::RetiredExecutables => !self.runtime_discovery.is_empty(),
        }
    }

    pub(super) fn all_unchanged(&self) -> bool {
        self.executables
            .values()
            .all(|file| file.check(&self.roots))
    }

    pub(super) fn check(&self, path: &Path) -> bool {
        self.proved()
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
    group: &RecorderGroup,
) -> Result<Product, String> {
    let result = record_inner(folder, recording, cwd, run_id, until, group);
    memory_refusal(group).map_or(result, Err)
}

pub(super) fn memory_refusal(group: &RecorderGroup) -> Option<String> {
    let events = match group.memory_events() {
        Ok(events) => events,
        Err(why) => {
            return Some(format!(
                "could not verify Rust recorder memory events: {why}"
            ));
        }
    };
    let reason = match group.pressure_fault() {
        Some(why) => why,
        None if events.max > 0 => "Rust recorder memory limit reached",
        None if events.oom_kill > 0 => "Rust recorder had an OOM kill",
        None => return None,
    };
    Some(format!(
        "{reason} (memory.events.local max {}, oom_kill {})",
        events.max, events.oom_kill
    ))
}

fn record_inner(
    folder: &Folder,
    recording: &wire::RecordCases,
    cwd: &Path,
    run_id: ReportUuid,
    until: Instant,
    group: &RecorderGroup,
) -> Result<Product, String> {
    let root = &recording.root;
    let directory = recording
        .directory
        .as_ref()
        .ok_or("the producer directory is missing")?;
    directory.verify(root).map_err(|why| why.to_string())?;
    let roots = Roots::new(
        recording
            .directory
            .as_ref()
            .ok_or("the producer directory is missing")?
            .reopen_artifacts(root)?,
    );
    let scratch = folder.claim_child(PRODUCER)?;
    let toolchain = cargo::Toolchain::select(cwd, until, Some(group))?;
    let request: wire::Request = wire::read(folder, wire::REQUEST)?;
    let workspace = request
        .cargo
        .producer_workspace(toolchain.cargo(), cwd, until, group)?;
    if !workspace.starts_with(root.canonicalize().map_err(|why| why.to_string())?) {
        return Err("the Rust producer workspace is outside the checkout".into());
    }
    let claim = Claim {
        deadline: recording.deadline,
        run_id: run_id.to_string(),
        toolchain,
        workspace,
    };
    wire::write(&scratch, CLAIM, &claim)?;
    let start = launch(
        folder,
        root,
        cwd,
        &claim,
        &roots,
        request.cargo.profile_directory(),
        group,
    )?;
    let prepared: Prepared = wire::read(&scratch, READY)?;
    let observed = start
        .questions
        .filter(|log| claim.toolchain.observed(log))
        .ok_or("the fresh Cargo build did not produce a complete toolchain trace")?;
    let proved = validate(&roots, &prepared, &observed)
        .ok_or("the fresh Cargo build did not produce a complete executable and discovery proof")?;
    Ok(Product {
        prepared: Some(prepared),
        mode: RustCaseMode::TracedProducer,
        questions: Some(observed),
        started_unix_ns: start.unix_ns,
        workspace: claim.workspace,
        discovery_execs: proved.discovery_execs,
        runtime_discovery: Vec::new(),
        roots,
        executables: proved.executables,
    })
}

struct RecordedStart {
    unix_ns: i64,
    questions: Option<QuestionLog>,
}

fn launch(
    folder: &Folder,
    root: &Path,
    cwd: &Path,
    claim: &Claim,
    roots: &Roots,
    profile_directory: &str,
    group: &RecorderGroup,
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
    let scratch = folder
        .path()
        .join(PRODUCER)
        .canonicalize()
        .map_err(|why| why.to_string())?;
    let session = Session::in_recorder(group).map_err(|why| format!("{why:?}"))?;
    let outputs = [roots.target().to_owned(), roots.build().to_owned()];
    // The internal scheduler has no CLI signal dispatch between this read and the held launch.
    let expected_launch = expected_streaming_launch_digest(0).ok();
    let home = cargo::bookkeeping_home(&cwd);
    let expected_launch = expected_launch.filter(|_| home.is_some());
    let mut setup = Some(RustCargoTraceSetup {
        root,
        cwd,
        scratch: std::iter::once(scratch)
            .chain(outputs.iter().cloned())
            .collect(),
        home,
        program: claim.toolchain.cargo().to_owned(),
        workspace: claim.workspace.clone(),
        targets: outputs.into(),
        profile: profile_directory.into(),
        streaming: expected_launch.is_some(),
    });
    let mut trace = None;
    let mut unix_ns = 0;
    let mut recorder = |closed| {
        let setup = setup.take().ok_or("the Rust producer was already placed")?;
        let recording = IsolatedTrace::rust_cargo(group, setup, closed, until)
            .map_err(|why| why.to_string())?;
        if expected_launch.is_some() && !recording.streaming_cargo() {
            return Err("the producer decoder could not pin its Cargo launch proof".into());
        }
        let prefix = recording.prefix();
        trace = Some(recording);
        unix_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|elapsed| i64::try_from(elapsed.as_nanos()).ok())
            .ok_or("the producer clock did not return a Unix timestamp")?;
        Ok(prefix)
    };
    let mut capture = session.recorded(&mut recorder);
    if expected_launch.is_some() {
        capture = capture.with_streaming_launch_facts();
    }
    let output = capture
        .run_checked(
            &command,
            false,
            until.saturating_duration_since(Instant::now()),
            ByteBudget::new(MAX_OUTPUT),
            None,
        )
        .map_err(|why| format!("could not record Rust production: {why:?}"))?;
    let launch = capture.take_launch_facts().and_then(Result::ok);
    drop(capture);
    if output.code != Some(0) {
        if let Some(trace) = trace {
            let receipt = trace.traffic_receipt();
            drop(trace);
            super::traffic::producer(receipt.and_then(|receipt| receipt.read()), false);
        }
        return Err(format!(
            "the recorded Rust producer exited {:?}: {}",
            output.code,
            output.stderr.trim()
        ));
    }
    let questions = trace.and_then(|trace| {
        let traffic = trace.traffic_receipt();
        let result = trace.finish_cargo(output.code, until, launch.as_ref().zip(expected_launch));
        super::traffic::producer(traffic.and_then(|receipt| receipt.read()), result.is_ok());
        result.map_or_else(
            |why| {
                eprintln!("Rust producer evidence refused: {why:?}");
                None
            },
            Some,
        )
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
    let scratch = Folder::open_private(&folder.path().join(PRODUCER))?;
    let claim: Claim = wire::read(&scratch, CLAIM)?;
    let until = claim
        .deadline
        .instant()
        .filter(|deadline| {
            *deadline <= target_deadline && claim.deadline.stamp() == recording.deadline.stamp()
        })
        .ok_or("invalid Rust producer recorder deadline")?;
    let root = &recording.root;
    let roots = Roots::new(
        recording
            .directory
            .as_ref()
            .ok_or("the producer directory is missing")?
            .reopen_artifacts(root)?,
    );
    if !roots.pristine() {
        return Err("the Rust producer did not start from empty Cargo directories".into());
    }
    let cwd = std::env::current_dir().map_err(|why| why.to_string())?;
    if !crate::builds::seed::direct_compiler_supported(&cwd)? {
        return Err(
            "Rust producer evidence requires Cargo's own compiler without a wrapper".into(),
        );
    }
    if claim.toolchain != cargo::Toolchain::select(&cwd, until, None)? {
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
    let discovered = native::discover(
        &folder,
        &request,
        &metadata,
        &messages,
        run_id,
        until,
        |paths| snapshot(root, &roots, &messages, paths, until),
    )?;
    let executables = if discovered.snapshots.iter().all(|file| file.check(&roots)) {
        discovered.snapshots
    } else {
        Vec::new()
    };
    wire::write(
        &scratch,
        READY,
        &Prepared {
            metadata,
            messages,
            inventory: discovered.inventory,
            executables,
            discovery_children: discovered.children,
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

struct ProvedInventory {
    executables: BTreeMap<PathBuf, Witness>,
    discovery_execs: Vec<RustDiscoveryExec>,
}

fn validate(roots: &Roots, prepared: &Prepared, log: &QuestionLog) -> Option<ProvedInventory> {
    use nextest_runner::metadata::RustTestSuiteStatusSummary as Status;
    let made = proof::made_in_trace(roots, log);
    let expected: BTreeSet<_> = prepared
        .inventory
        .rust_suites
        .values()
        .filter(|suite| suite.status == Status::LISTED)
        .map(|suite| suite.binary.binary_path.as_std_path())
        .collect();
    let all_outputs_proved = prepared
        .executables
        .iter()
        .all(|witness| made.created.contains(witness.path()) && witness.check(roots));
    if prepared.executables.is_empty()
        || !all_outputs_proved
        || !expected.iter().all(|path| {
            prepared
                .executables
                .iter()
                .any(|witness| witness.path() == *path)
        })
    {
        return None;
    }
    let discovery_execs = discovery::authenticate(&expected, &prepared.discovery_children, &made)?;
    let executables = prepared
        .executables
        .iter()
        .map(|witness| (witness.path().to_owned(), witness.clone()))
        .collect();
    Some(ProvedInventory {
        executables,
        discovery_execs,
    })
}

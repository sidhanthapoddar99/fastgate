//! Observe the inventory of the exact executables selected by a retired ordinary Cargo build.

use super::super::{
    case_records,
    producer::{
        Product,
        proof::{Roots, Witness},
    },
};
use super::{Build, PreparedRun, Setup};

pub(in crate::nextest::fork) mod budget;
mod run;
use crate::contract::RustRuntimeDiscovery;
use fastgate_observe::{CaseTraceEvidence, IsolatedTrace, QuestionLog};
use fastgate_process::process::capture::{ByteBudget, CaseDeadline, CaseGroups, CaseTrace};
use nextest_runner::{
    list::{RustTestSuiteStatus, TestList},
    managed::{CapturedCase, Managed},
};
pub(super) use run::attempt;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

pub(super) fn list<'a>(
    build: Build<'a>,
    setup: &Setup<'a>,
    run: &PreparedRun<'_>,
    proof: Option<Arc<Discovery>>,
    cutoff: Instant,
    listing_deadline: Instant,
    budget: &Arc<budget::Budget>,
) -> Result<(TestList<'a>, Option<Product>, Duration), String> {
    let cases = match &proof {
        Some(proof) => build.list(
            setup,
            run.listing_width,
            &proof.observe(
                run.managed.clone(),
                cutoff,
                listing_deadline,
                Arc::clone(budget),
            ),
        )?,
        None => build.list(setup, run.listing_width, &run.managed)?,
    };
    let finalizing = Instant::now();
    let product = proof
        .and_then(|proof| Arc::try_unwrap(proof).ok())
        .and_then(|proof| proof.finish(setup.graph.workspace().root().as_std_path(), &cases));
    Ok((cases, product, finalizing.elapsed()))
}

pub(super) struct Discovery {
    root: PathBuf,
    roots: Roots,
    executable: BTreeMap<PathBuf, Witness>,
    started: i64,
    finished: Mutex<Vec<(RustRuntimeDiscovery, bool)>>,
}

impl Discovery {
    pub(super) fn snapshot(
        root: PathBuf,
        metadata: &str,
        paths: BTreeSet<PathBuf>,
        until: Instant,
    ) -> Option<Arc<Self>> {
        const MAX_IMAGES: usize = 1024;
        if paths.is_empty() || paths.len() > MAX_IMAGES {
            return None;
        }
        let started = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()?;
        let started = i64::try_from(started.as_nanos()).ok()?;
        #[derive(serde::Deserialize)]
        struct Placement {
            target_directory: PathBuf,
            build_directory: PathBuf,
        }
        let placement: Placement = serde_json::from_str(metadata).ok()?;
        let executable = fastgate_observe::probe::within(until, move || {
            let roots = Roots::retired(
                &root,
                &placement.target_directory,
                &placement.build_directory,
            )?;
            let files = paths
                .into_iter()
                .map(|path| {
                    Witness::snapshot(&root, &roots, path.clone(), until).map(|stamp| (path, stamp))
                })
                .collect::<Option<BTreeMap<_, _>>>()?;
            Some(Self {
                root,
                roots,
                executable: files,
                started,
                finished: Mutex::default(),
            })
        })
        .ok()??;
        Some(Arc::new(executable))
    }

    pub(super) fn observe(
        self: &Arc<Self>,
        managed: Managed,
        cutoff: Instant,
        listing_deadline: Instant,
        budget: Arc<budget::Budget>,
    ) -> Managed {
        let proof = Arc::clone(self);
        managed.with_discovery_capture(listing_deadline, move |groups, command, limit, bytes| {
            proof.capture(groups, command, limit, bytes, cutoff, &budget)
        })
    }

    fn capture(
        &self,
        groups: &CaseGroups,
        command: Command,
        limit: CaseDeadline,
        bytes: ByteBudget,
        cutoff: Instant,
        budget: &budget::Budget,
    ) -> CapturedCase {
        let program = PathBuf::from(command.get_program());
        let ignored = command
            .get_args()
            .last()
            .is_some_and(|arg| arg == "--ignored");
        let mut trace = None;
        let window = budget.discovery(limit);
        let (outcome, until) = groups.capture_recorded(
            command,
            window.clock,
            Duration::from_secs(2),
            bytes,
            |command, closed, startup| {
                let startup = startup
                    .min(cutoff)
                    .min(Instant::now() + Duration::from_millis(100));
                if Instant::now() >= startup || !self.unchanged(&program) {
                    return None;
                }
                let cwd = command.get_current_dir()?.to_owned();
                trace = IsolatedTrace::rust_case(
                    groups.recorder()?,
                    self.root.clone(),
                    cwd,
                    program.clone(),
                    closed,
                    startup,
                    cutoff,
                )
                .ok();
                trace
                    .as_ref()
                    .map(|trace| CaseTrace::detached(trace.detached_prefix()))
            },
        );
        let capture = CapturedCase::guard_finished(outcome);
        let finalizing = Instant::now();
        if let Some(trace) = trace {
            let proof_until = window.finish_by(finalizing, until, until.min(cutoff));
            self.retired(trace, &capture, program, ignored, proof_until);
        }
        window.settle(until, finalizing.elapsed());
        capture
    }

    fn unchanged(&self, path: &Path) -> bool {
        self.executable
            .get(path)
            .is_some_and(|file| file.check(&self.roots))
    }

    fn retired(
        &self,
        trace: IsolatedTrace,
        capture: &CapturedCase,
        program: PathBuf,
        ignored: bool,
        until: Instant,
    ) {
        let Some(output) = capture
            .outcome
            .as_ref()
            .ok()
            .filter(|out| out.status.success() && !out.survivors && !out.leaked)
        else {
            return;
        };
        let Some(CaseTraceEvidence::Full(log)) = trace
            .finish_case(
                output.status.code(),
                until.min(Instant::now() + Duration::from_millis(250)),
            )
            .ok()
        else {
            return;
        };
        if !executed(&log, output.pid, &program)
            || !case_records::enumerable_without_writes(&log)
            || !self.unchanged(&program)
        {
            return;
        }
        if let Ok(mut finished) = self.finished.lock() {
            finished.push((
                RustRuntimeDiscovery {
                    pid: output.pid,
                    path: program,
                },
                ignored,
            ));
        }
    }

    pub(super) fn finish(self, workspace: &Path, cases: &TestList<'_>) -> Option<Product> {
        if !workspace.starts_with(&self.root)
            || !self.executable.values().all(|file| file.check(&self.roots))
        {
            return None;
        }
        let events = self.finished.into_inner().ok()?;
        let expected: BTreeSet<_> = cases
            .iter()
            .filter(|suite| matches!(suite.status, RustTestSuiteStatus::Listed { .. }))
            .flat_map(|suite| {
                [false, true].map(|ignored| (suite.binary_path.as_std_path(), ignored))
            })
            .collect();
        let actual: BTreeSet<_> = events
            .iter()
            .map(|(event, ignored)| (event.path.as_path(), *ignored))
            .collect();
        if expected.is_empty()
            || actual != expected
            || actual.len() != events.len()
            || events
                .iter()
                .map(|(event, _)| event.pid)
                .collect::<BTreeSet<_>>()
                .len()
                != events.len()
        {
            return None;
        }
        Some(Product::from_retired(
            self.roots,
            self.executable,
            workspace.to_owned(),
            self.started,
            events.into_iter().map(|(event, _)| event).collect(),
        ))
    }
}

pub(in crate::nextest::fork) fn executed(log: &QuestionLog, pid: u32, program: &Path) -> bool {
    log.recorded_payload_exec()
        .is_some_and(|exec| exec.pid == pid && exec.path == program)
}

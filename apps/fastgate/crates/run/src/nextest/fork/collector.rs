//! Record the cases started by a proved Rust producer, alongside their ordinary verdicts.

pub(super) mod case_environment;

use super::{case_records::CaseRecords, native::runtime::budget::Budget};
use super::{producer::Product, wire};
use crate::case::CaseId;
use crate::contract::RustCaseEvidence;
use crate::folder::Folder;
use fastgate_observe::{CaseTraceEvidence, IsolatedTrace};
use fastgate_process::process::capture::{ByteBudget, CaseDeadline, CaseGroups, CaseTrace};
use nextest_runner::managed::{CapturedCase, Managed};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

pub(super) struct Collector {
    root: PathBuf,
    cutoff: Instant,
    lease: Option<String>,
    product: Arc<Product>,
    cohort_digests: BTreeMap<String, [u8; 32]>,
    expected_environments: BTreeMap<CaseId, [u8; 32]>,
    records: Mutex<CaseRecords>,
    runtime_budget: Option<Budget>,
    traffic: Mutex<super::traffic::Cases>,
}

impl Collector {
    pub(super) fn attach(
        managed: Managed,
        root: PathBuf,
        product: Arc<Product>,
        cohort_digests: BTreeMap<String, [u8; 32]>,
        expected_environments: BTreeMap<CaseId, [u8; 32]>,
        runtime_budget: Option<Budget>,
    ) -> (Managed, Option<Arc<Self>>) {
        if !product.proved() {
            return (managed, None);
        }
        // The scheduler still needs time to report cases and publish its completion.
        let Some(cutoff) = managed.deadline().checked_sub(Duration::from_millis(100)) else {
            return (managed, None);
        };
        let collector = Arc::new(Self {
            root,
            cutoff,
            lease: managed.case_lease().map(str::to_owned),
            product,
            cohort_digests,
            expected_environments,
            records: Mutex::new(CaseRecords::new()),
            runtime_budget,
            traffic: Mutex::default(),
        });
        let captures = Arc::clone(&collector);
        let managed =
            managed.with_case_capture(move |groups, id, command, deadline, grace, bytes| {
                captures.capture(groups, id, command, deadline, grace, bytes)
            });
        (managed, Some(collector))
    }

    fn capture(
        &self,
        groups: &CaseGroups,
        id: &str,
        command: Command,
        deadline: CaseDeadline,
        grace: Duration,
        bytes: ByteBudget,
    ) -> CapturedCase {
        let id = CaseId(id.to_owned());
        let program = PathBuf::from(command.get_program());
        let mut facts = None;
        let mut trace = None;
        let window = self
            .runtime_budget
            .as_ref()
            .map(|budget| budget.case(deadline, &command));
        let deadline = window.as_ref().map_or(deadline, |window| window.clock);
        let (outcome, deadline) =
            groups.capture_recorded(command, deadline, grace, bytes, |command, closed, setup| {
                let now = Instant::now();
                let setup = setup.min(self.cutoff).min(now + Duration::from_millis(100));
                if now >= setup || !self.product.check(&program) {
                    return None;
                }
                let cwd = command
                    .get_current_dir()
                    .map(Path::to_owned)
                    .or_else(|| std::env::current_dir().ok())?;
                let expected = self.expected_environments.get(&id)?;
                facts =
                    case_environment::capture_verified(command, self.lease.as_deref(), expected);
                facts.as_ref()?;
                trace = IsolatedTrace::rust_case(
                    groups.recorder()?,
                    self.root.clone(),
                    cwd,
                    program.clone(),
                    closed,
                    setup,
                    self.cutoff,
                )
                .ok();
                trace
                    .as_ref()
                    .map(|trace| CaseTrace::detached(trace.detached_prefix()))
            });
        let captured = CapturedCase::guard_finished(outcome);
        let finalizing = Instant::now();
        let until = deadline.min(self.cutoff);
        let until = window.as_ref().map_or_else(
            || until.min(finalizing + Duration::from_millis(250)),
            |window| window.finish_by(finalizing, deadline, until),
        );
        let evidence = trace.and_then(|trace| {
            let receipt = trace.traffic_receipt();
            let evidence = (|| {
                let output = captured
                    .outcome
                    .as_ref()
                    .ok()
                    .filter(|out| !out.leaked && !out.survivors)?;
                if Instant::now() >= until || !self.product.check(&program) {
                    return None;
                }
                let evidence = trace.finish_case(output.status.code(), until).ok()?;
                if self.product.mode == crate::contract::RustCaseMode::RetiredExecutables {
                    super::case_records::runtime_trace(evidence, output.pid, &program)
                } else {
                    Some(evidence)
                }
            })();
            self.traffic
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .observe(
                    receipt.and_then(|receipt| receipt.read()),
                    matches!(&evidence, Some(CaseTraceEvidence::Full(_))),
                );
            evidence
        });
        if Instant::now() < self.cutoff {
            self.records
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .observe(id, &program, facts, evidence);
        }
        if let Some(window) = window {
            window.settle(deadline, finalizing.elapsed());
        }
        captured
    }

    pub(super) fn supports_omissions(&self, selected: &[CaseId]) -> bool {
        self.records
            .lock()
            .is_ok_and(|records| records.supports_omissions(selected, self.product.mode))
    }

    pub(super) fn finish(
        &self,
        folder: &Folder,
        selected: &[CaseId],
        passed: &BTreeSet<CaseId>,
    ) -> Option<[u8; 32]> {
        let product = self.product.clone();
        if !product.proved()
            || (product.mode == crate::contract::RustCaseMode::RetiredExecutables
                && !product.all_unchanged())
        {
            return None;
        }
        let started = self.product.started_unix_ns;
        let nanos = u64::try_from(started).ok()?;
        let span_start = UNIX_EPOCH.checked_add(Duration::from_nanos(nanos))?;
        let records = std::mem::replace(
            &mut *self
                .records
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            CaseRecords::new(),
        );
        let until = fastgate_observe::probe::deadline(Some(self.cutoff));
        let cohort_digests = self.cohort_digests.clone();
        let selected = selected.to_vec();
        let passed = passed.clone();
        wire::write_cases_before(folder.clone(), until, move || {
            let cases = records.finish_by(&selected, &passed, span_start, Some(until));
            Some(RustCaseEvidence {
                mode: product.mode,
                started_unix_ns: started,
                producer: product.questions.clone(),
                producer_workspace: product.workspace.clone(),
                discovery_execs: product.discovery_execs.clone(),
                runtime_discovery: product.runtime_discovery.clone(),
                producer_directory: None,
                executables: product.stamps(),
                cohort_digests,
                cases,
            })
        })
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        self.traffic
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .report();
    }
}

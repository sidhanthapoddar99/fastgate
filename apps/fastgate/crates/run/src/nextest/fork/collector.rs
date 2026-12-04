//! Record the cases started by a proved Rust producer, alongside their ordinary verdicts.

pub(super) mod case_environment;

use super::case_records::CaseRecords;
use super::{producer::Product, wire};
use crate::case::CaseId;
use crate::contract::RustCaseEvidence;
use crate::folder::Folder;
use fastgate_observe::Trace;
use fastgate_process::process::capture::{ByteBudget, CaseGroups, CaseTrace};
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
}

impl Collector {
    pub(super) fn attach(
        managed: Managed,
        root: PathBuf,
        product: Arc<Product>,
        cohort_digests: BTreeMap<String, [u8; 32]>,
        expected_environments: BTreeMap<CaseId, [u8; 32]>,
    ) -> (Managed, Option<Arc<Self>>) {
        if product.questions.is_none() {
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
        deadline: Instant,
        grace: Duration,
        bytes: ByteBudget,
    ) -> CapturedCase {
        let id = CaseId(id.to_owned());
        let program = PathBuf::from(command.get_program());
        let facts = self.expected_environments.get(&id).and_then(|expected| {
            case_environment::capture_verified(&command, self.lease.as_deref(), expected)
        });
        let cwd = command
            .get_current_dir()
            .map(Path::to_owned)
            .or_else(|| std::env::current_dir().ok());
        let mut trace = None;
        let observe = cwd.filter(|_| {
            facts.is_some() && Instant::now() < self.cutoff && self.product.check(&program)
        });
        let outcome = if let Some(cwd) = observe {
            groups.capture_recorded(command, deadline, grace, bytes, |closed| {
                trace = Trace::narrow_case(self.root.clone(), cwd, program.clone(), closed).ok();
                trace
                    .as_ref()
                    .map(|trace| CaseTrace::detached(trace.detached_prefix()))
            })
        } else {
            groups.capture(command, deadline, grace, bytes)
        };
        let captured = CapturedCase::guard_finished(outcome);
        let until = deadline
            .min(self.cutoff)
            .min(Instant::now() + Duration::from_millis(250));
        let log = trace.and_then(|trace| {
            let output = captured
                .outcome
                .as_ref()
                .ok()
                .filter(|out| !out.leaked && !out.survivors)?;
            if Instant::now() >= until || !self.product.check(&program) {
                return None;
            }
            trace.finish_narrow(output.status.code(), until).ok()
        });
        if Instant::now() >= self.cutoff {
            return captured;
        }
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .observe(id, &program, facts, log);
        captured
    }

    pub(super) fn no_shared_writes(&self, selected: &[CaseId]) -> bool {
        self.records
            .lock()
            .is_ok_and(|records| records.no_shared_writes(selected))
    }

    pub(super) fn finish(
        &self,
        folder: &Folder,
        selected: &[CaseId],
        passed: &BTreeSet<CaseId>,
    ) -> Option<[u8; 32]> {
        let product = self.product.clone();
        product.questions.as_ref()?;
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
                started_unix_ns: started,
                producer: product.questions.clone()?,
                producer_workspace: product.workspace.clone(),
                discovery_execs: product.discovery_execs.clone(),
                producer_directory: None,
                executables: product.stamps(),
                cohort_digests,
                cases,
            })
        })
    }
}

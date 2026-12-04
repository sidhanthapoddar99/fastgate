//! Each launch gets a pending mark. One writer settles all verified leaves of the invocation.

mod files;
mod hedge;
mod pregate;
mod proof;
mod rust;
mod subset;
use super::recipe;
use crate::commands::run::machine::jobs::{
    Driver, RunId, TargetJob, cache::lookup::Source, reports::Packet,
};
use crate::runview::cache::Decision;
use fastgate_answer::{Memo, NoLease};
use fastgate_home::{Home, ProjectId};
use fastgate_passes::{Checkout, Store};
use fastgate_reuse::{Attempt, Completed, Disposition, Outcome, PassDetails, Verdict, Writer};
use fastgate_tree::{Coverage, Digest, Facts};
use fastgate_walk::{Enrolment, Refusal};
pub(in crate::commands::run) use pregate::speculative_files;
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Mutex, MutexGuard, OnceLock, atomic::AtomicBool},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Default)]
pub(in crate::commands::run::machine::jobs) struct Resources {
    store: OnceLock<Result<Store, String>>,
    checkout: OnceLock<Result<Checkout, String>>,
}

impl Resources {
    fn open(&self, home: &Home, project: &ProjectId, root: &Path) -> Result<Writer<'_>, String> {
        let checkout = self
            .checkout
            .get_or_init(|| Checkout::of(root).map_err(|why| why.to_string()))
            .as_ref()
            .map_err(Clone::clone)?;
        let store = self
            .store
            .get_or_init(|| fastgate_reuse::open_store(home, project).map_err(|why| why.cause))
            .as_ref()
            .map_err(Clone::clone)?;
        Ok(Writer::new(store, checkout))
    }

    fn store(&self) -> Option<&Store> {
        self.store.get()?.as_ref().ok()
    }
}

pub(in crate::commands::run::machine::jobs) struct Session<'s> {
    resources: &'s Resources,
    state: Mutex<State<'s>>,
    landing_disagreement: AtomicBool,
}

enum Prepared {
    Command(recipe::Prepared),
    Rust(recipe::rust::Rust),
}

impl Prepared {
    fn recipe(&self) -> &fastgate_tree::Recipe {
        match self {
            Self::Command(prepared) => &prepared.recipe,
            Self::Rust(prepared) => &prepared.recipe,
        }
    }

    fn roots(&self) -> &fastgate_walk::Roots {
        match self {
            Self::Command(prepared) => &prepared.roots,
            Self::Rust(prepared) => &prepared.roots,
        }
    }

    fn launches(&self) -> &[std::path::PathBuf] {
        match self {
            Self::Command(prepared) => &prepared.launches,
            Self::Rust(_) => &[],
        }
    }
}

#[derive(Default)]
struct State<'s> {
    writer: Option<Writer<'s>>,
    begun: BTreeMap<String, Result<Begun<'s>, String>>,
    files: BTreeMap<String, Result<files::BegunFiles<'s>, String>>,
    memo: Memo,
}

struct Begun<'s> {
    target: String,
    prepared: Prepared,
    attempt: Attempt<'s>,
    weak: fastgate_tree::Digest,
    started: u64,
    sample: Option<crate::commands::worktree_cache::Sampled>,
    cut_passes: BTreeMap<fastgate_cut::CaseId, fastgate_reuse::CutCaseDraft>,
    cut_span: Option<fastgate_reuse::RuntimeRevisions>,
}

impl Begun<'_> {
    fn cross_sample(&self) -> Option<crate::commands::worktree_cache::Sampled> {
        self.sample.filter(|sample| sample.cross_key.is_some())
    }

    fn refuse_count_change(self, why: &str) -> Result<Disposition, String> {
        self.attempt
            .refuse_retired_sample()
            .map_err(|why| why.cause)?;
        Ok(Disposition::Quarantined(why.into()))
    }
}

impl<'s> Session<'s> {
    pub(in crate::commands::run::machine::jobs) fn new(resources: &'s Resources) -> Self {
        Self {
            resources,
            state: Mutex::new(State::default()),
            landing_disagreement: AtomicBool::new(false),
        }
    }

    fn state(&self) -> MutexGuard<'_, State<'s>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(in crate::commands::run::machine::jobs) fn begin(
        &self,
        driver: &Driver<'_, '_, '_>,
        job: &TargetJob,
        run: &RunId,
    ) {
        let source = Source::worker(driver.work, driver.home, driver.selection_memo);
        if let Some(assignment) = &job.files {
            let prepared = self.begin_files(driver, &source, &job.target, assignment);
            self.state().files.insert(run.as_str().to_owned(), prepared);
            return;
        }
        let prepared = match job.record_rust_cases {
            Some(mode) if mode == driver.work.rust_case_mode => {
                recipe::rust::prepare(&source, &job.target).map(Prepared::Rust)
            }
            Some(_) => Err("the Rust job requested a different case proof mode".into()),
            None => recipe::prepare(&source, &job.target).map(Prepared::Command),
        };
        let result = prepared
            .and_then(|prepared| self.start(driver, &job.target, prepared, job.tree_sample));
        self.state().begun.insert(run.as_str().to_owned(), result);
    }

    fn start(
        &self,
        driver: &Driver<'_, '_, '_>,
        target: &str,
        prepared: Prepared,
        sample: Option<crate::commands::worktree_cache::Sampled>,
    ) -> Result<Begun<'s>, String> {
        let mut state = self.state();
        if state.writer.is_none() {
            state.writer = Some(self.resources.open(
                driver.home,
                driver.work.project,
                prepared.roots().checkout(),
            )?);
        }
        let store = self
            .resources
            .store()
            .ok_or("the test tree writer could not open its store")?;
        let weak = store
            .weak_for_target(target, prepared.recipe())
            .map_err(|why| why.cause)?;
        let State { memo, writer, .. } = &mut *state;
        let writer = writer.as_ref().ok_or("the test tree writer is missing")?;
        let predicted = Enrolment {
            launch: prepared.launches(),
            ..Enrolment::default()
        };
        let attempt = writer
            .begin(&weak, prepared.roots(), predicted, memo, &NoLease)
            .map_err(|why| why.cause)?;
        let sample = sample.filter(|sample| sample.matches(weak, store.generation()));
        Ok(Begun {
            target: target.to_owned(),
            prepared,
            attempt,
            weak,
            started: now(),
            sample,
            cut_passes: BTreeMap::new(),
            cut_span: None,
        })
    }

    pub(in crate::commands::run::machine::jobs) fn settle(
        &self,
        driver: &Driver<'_, '_, '_>,
        target: &str,
        packet: &mut Packet,
        miss: &str,
    ) -> (Decision, String) {
        let mut state = self.state();
        let evidence = packet.worker.tree.take();
        let rust_evidence = packet.worker.rust_cases.take();
        let result = packet.worker.document["run_id"]
            .as_str()
            .and_then(|run| state.begun.remove(run))
            .ok_or_else(|| "the test did not have a begun tree attempt".into())
            .and_then(|begun| begun)
            .and_then(|begun| {
                if matches!(begun.prepared, Prepared::Rust(_)) {
                    state.finish_rust(driver, target, packet, rust_evidence.as_ref(), begun)
                } else {
                    state.finish_leaf(driver, target, packet, evidence, begun)
                }
            });
        match result {
            Ok(Disposition::Pass(_)) => (
                Decision::Miss,
                format!("{miss}. The test earned a tree pass"),
            ),
            Ok(Disposition::ShapeOnly(why)) => (
                Decision::Miss,
                format!("{miss}. The test taught the question shape: {why}"),
            ),
            Ok(Disposition::Refused(_)) => (
                Decision::Miss,
                "the failing test refused its recorded key".into(),
            ),
            Ok(Disposition::Unkeyable(why) | Disposition::Quarantined(why)) | Err(why) => {
                (Decision::Unkeyable, why)
            }
            Ok(_) => (
                Decision::Unkeyable,
                "the test did not complete a reusable tree attempt".into(),
            ),
        }
    }

    pub(in crate::commands::run::machine::jobs) fn cancel(&self, run: &RunId) {
        let mut state = self.state();
        state.cancel_files(run);
        if let Some(Ok(begun)) = state.begun.remove(run.as_str())
            && let Err(why) = state.finish_attempt(begun.attempt, Outcome::Cancelled)
        {
            let diagnostic = fastgate_diag::Diagnostic::warning(
                &fastgate_diag::codes::home::PASS_NOT_STORED,
                why,
            );
            crate::frame::emit::write_diagnostic(&diagnostic);
        }
    }

    pub(in crate::commands::run::machine::jobs) fn publish(&self) -> Result<(), String> {
        self.state().writer.take().map_or(Ok(()), |writer| {
            writer.publish().map(|_| ()).map_err(|why| why.cause)
        })
    }
}

impl<'s> State<'s> {
    fn finish_leaf(
        &mut self,
        driver: &Driver<'_, '_, '_>,
        target: &str,
        packet: &Packet,
        evidence: Option<crate::frame::worker::TreeEvidence>,
        begun: Begun<'s>,
    ) -> Result<Disposition, String> {
        let run = packet.worker.document["run_id"]
            .as_str()
            .ok_or("no exact test run was reported")?;
        let Prepared::Command(prepared) = &begun.prepared else {
            return Err("the test run did not have a whole command recipe".into());
        };
        match proof::evidence_for(driver, target, run, packet, evidence.as_ref(), prepared) {
            Ok(fresh) => self.finish_record(driver, begun, fresh),
            Err(why) => {
                if let Some(sample) = begun.cross_sample()
                    && proof::verified_green_counts(driver, target, packet)
                        .is_some_and(|counts| (counts.passed, counts.skipped) != sample.counts)
                {
                    return begun
                        .refuse_count_change("the sampled cross-checkout test counts differed");
                }
                let outcome = if begun.sample.is_some() && proof::disagreed(packet) {
                    Outcome::Completed(Completed {
                        walk: Err(&Refusal::NoQuestions),
                        witness: &[],
                        facts: &Facts::new(),
                        allow_old_external: true,
                        verdict: Verdict::Failed,
                    })
                } else {
                    Outcome::Partial
                };
                let settled = self.finish_attempt(begun.attempt, outcome)?;
                if matches!(settled, Disposition::Quarantined(_)) {
                    Ok(settled)
                } else {
                    Err(why)
                }
            }
        }
    }

    fn finish_record(
        &mut self,
        driver: &Driver<'_, '_, '_>,
        begun: Begun<'s>,
        fresh: proof::Fresh,
    ) -> Result<Disposition, String> {
        if let Some(sample) = begun.cross_sample()
            && fresh
                .counts
                .is_some_and(|counts| (counts.passed, counts.skipped) != sample.counts)
        {
            return begun.refuse_count_change("the sampled cross-checkout test counts differed");
        }
        let coverage = Coverage::new();
        let verdict = fresh.counts.map_or(Verdict::Failed, |counts| {
            Verdict::Passed(PassDetails {
                coverage: &coverage,
                counts,
                run: driver.invocation.run.as_str(),
                started_ms: begun.started,
                finished_ms: now().max(begun.started),
                version: None,
            })
        });
        let outcome = Outcome::Completed(Completed {
            walk: fresh.walk.as_ref(),
            witness: &[],
            facts: &fresh.facts,
            allow_old_external: !driver.work.landing_reuse,
            verdict,
        });
        let expected = begun
            .cross_sample()
            .and_then(|sample| sample.cross_key)
            .map(Digest);
        let landing_key = begun
            .sample
            .filter(|_| driver.work.landing_reuse)
            .map(|sample| Digest(sample.strong));
        self.finish_attempt_with_samples(begun.attempt, outcome, expected, landing_key)
    }

    fn finish_attempt(
        &mut self,
        attempt: Attempt<'s>,
        outcome: Outcome<'_>,
    ) -> Result<Disposition, String> {
        self.finish_attempt_with_samples(attempt, outcome, None, None)
    }

    fn finish_attempt_with_samples(
        &mut self,
        attempt: Attempt<'s>,
        outcome: Outcome<'_>,
        expected: Option<Digest>,
        landing_key: Option<Digest>,
    ) -> Result<Disposition, String> {
        let mut ready = attempt
            .prepare(outcome, &mut self.memo, &NoLease)
            .map_err(|why| why.cause)?;
        if let Some(key) = expected {
            ready.mark_cross_clean(key);
        }
        if let Some(key) = landing_key {
            ready.mark_landing_clean(key);
        }
        self.writer
            .as_mut()
            .ok_or("the test tree writer is missing")?
            .push(ready)
            .map_err(|why| why.cause)
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

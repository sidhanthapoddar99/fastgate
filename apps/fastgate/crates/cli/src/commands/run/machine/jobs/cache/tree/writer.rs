//! Each launch gets a pending mark. One writer settles all verified leaves of the invocation.

mod files;
mod pregate;
mod proof;
use super::recipe::{self, Prepared};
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
    sync::{Mutex, MutexGuard, OnceLock},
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
}

#[derive(Default)]
struct State<'s> {
    writer: Option<Writer<'s>>,
    begun: BTreeMap<String, Result<Begun<'s>, String>>,
    files: BTreeMap<String, Result<files::BegunFiles<'s>, String>>,
    memo: Memo,
}

struct Begun<'s> {
    prepared: Prepared,
    attempt: Attempt<'s>,
    started: u64,
    sampled: bool,
    cross_sample: Option<crate::commands::worktree_cache::Sampled>,
}

impl<'s> Session<'s> {
    pub(in crate::commands::run::machine::jobs) fn new(resources: &'s Resources) -> Self {
        Self {
            resources,
            state: Mutex::new(State::default()),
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
        let result = recipe::prepare(&source, &job.target).and_then(|prepared| {
            self.start(driver, &job.target, prepared, job.tree_sample)
        });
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
                prepared.roots.checkout(),
            )?);
        }
        let store = self
            .resources
            .store()
            .ok_or("the test tree writer could not open its store")?;
        let weak = store
            .weak_for_target(target, &prepared.recipe)
            .map_err(|why| why.cause)?;
        let State { memo, writer, .. } = &mut *state;
        let writer = writer.as_ref().ok_or("the test tree writer is missing")?;
        let predicted = Enrolment {
            launch: &prepared.launches,
            ..Enrolment::default()
        };
        let attempt = writer
            .begin(&weak, &prepared.roots, predicted, memo, &NoLease)
            .map_err(|why| why.cause)?;
        let sample = sample.filter(|sample| sample.matches(weak, store.generation()));
        Ok(Begun {
            prepared,
            attempt,
            started: now(),
            sampled: sample.is_some(),
            cross_sample: sample.filter(|sample| sample.cross_key.is_some()),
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
        let result = packet.worker.document["run_id"]
            .as_str()
            .and_then(|run| state.begun.remove(run))
            .ok_or_else(|| "the test did not have a begun tree attempt".into())
            .and_then(|begun| begun)
            .and_then(|begun| state.finish_leaf(driver, target, packet, evidence, begun));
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
        match proof::evidence_for(
            driver,
            target,
            run,
            packet,
            evidence.as_ref(),
            &begun.prepared,
        ) {
            Ok(fresh) => self.finish_record(driver, begun, fresh),
            Err(why) => {
                let outcome = if begun.sampled && proof::disagreed(packet) {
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
        if let Some(sample) = begun.cross_sample
            && fresh.counts.is_some_and(|counts| (counts.passed, counts.skipped) != sample.counts)
        {
            begun.attempt.refuse_retired_sample().map_err(|why| why.cause)?;
            return Ok(Disposition::Quarantined(
                "the sampled cross-checkout test counts differed".into(),
            ));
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
                allow_old_external: true,
                verdict,
            });
        let expected = begun.cross_sample.and_then(|sample| sample.cross_key).map(Digest);
        self.finish_attempt_with_cross(begun.attempt, outcome, expected)
    }

    fn finish_attempt(
        &mut self,
        attempt: Attempt<'s>,
        outcome: Outcome<'_>,
    ) -> Result<Disposition, String> {
        self.finish_attempt_with_cross(attempt, outcome, None)
    }

    fn finish_attempt_with_cross(
        &mut self,
        attempt: Attempt<'s>,
        outcome: Outcome<'_>,
        expected: Option<Digest>,
    ) -> Result<Disposition, String> {
        let mut ready = attempt
            .prepare(outcome, &mut self.memo, &NoLease)
            .map_err(|why| why.cause)?;
        if let Some(key) = expected {
            ready.mark_cross_clean(key);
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

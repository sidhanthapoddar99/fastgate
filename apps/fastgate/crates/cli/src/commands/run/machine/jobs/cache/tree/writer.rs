//! Each launch gets a pending mark. One writer settles all verified leaves of the invocation.

use super::recipe::{self, Prepared};
use crate::commands::run::machine::jobs::{Driver, Recipe, RunId, TargetJob, cache::{lookup::Source, report}, reports::Packet};
use crate::runview::cache::Decision;
use fastgate_answer::{Memo, NoLease};
use fastgate_config::RunKind;
use fastgate_home::{Home, ProjectId};
use fastgate_passes::{Checkout, Store};
use fastgate_reuse::{Attempt, Completed, Disposition, Outcome, PassDetails, Verdict, Writer};
use fastgate_tree::{Counts, Coverage};
use fastgate_walk::{Certified, Enrolment};
use std::{collections::BTreeMap, path::Path, sync::{Mutex, MutexGuard, OnceLock}, time::{SystemTime, UNIX_EPOCH}};

#[derive(Default)]
pub(in crate::commands::run::machine::jobs) struct Resources {
    store: OnceLock<Result<Store, String>>,
    checkout: OnceLock<Result<Checkout, String>>,
}

impl Resources {
    fn open(&self, home: &Home, project: &ProjectId, root: &Path) -> Result<Writer<'_>, String> {
        let checkout = self.checkout.get_or_init(|| Checkout::of(root).map_err(|why| why.to_string()))
            .as_ref().map_err(Clone::clone)?;
        let store = self.store.get_or_init(|| fastgate_reuse::open_store(home, project).map_err(|why| why.cause))
            .as_ref().map_err(Clone::clone)?;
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
    memo: Memo,
}

struct Begun<'s> {
    prepared: Prepared,
    attempt: Attempt<'s>,
    started: u64,
}

impl<'s> Session<'s> {
    pub(in crate::commands::run::machine::jobs) fn new(resources: &'s Resources) -> Self {
        Self { resources, state: Mutex::new(State::default()) }
    }

    fn state(&self) -> MutexGuard<'_, State<'s>> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(in crate::commands::run::machine::jobs) fn begin(&self, driver: &Driver<'_, '_, '_>, job: &TargetJob, run: &RunId) {
        let source = Source::worker(driver.work, driver.home, driver.selection_memo);
        let result = recipe::prepare(&source, &job.target).and_then(|prepared| self.start(driver, &job.target, prepared));
        self.state().begun.insert(run.as_str().to_owned(), result);
    }

    fn start(&self, driver: &Driver<'_, '_, '_>, target: &str, prepared: Prepared) -> Result<Begun<'s>, String> {
        let mut state = self.state();
        if state.writer.is_none() {
            state.writer = Some(self.resources.open(driver.home, driver.work.project, prepared.roots.checkout())?);
        }
        let store = self.resources.store().ok_or("the test tree writer could not open its store")?;
        let weak = store.weak_for_target(target, &prepared.recipe).map_err(|why| why.cause)?;
        let State { memo, writer, .. } = &mut *state;
        let writer = writer.as_ref().ok_or("the test tree writer is missing")?;
        let predicted = Enrolment { launch: &prepared.launches, ..Enrolment::default() };
        let attempt = writer.begin(&weak, &prepared.roots, predicted, memo, &NoLease).map_err(|why| why.cause)?;
        Ok(Begun { prepared, attempt, started: now() })
    }

    pub(in crate::commands::run::machine::jobs) fn settle(&self, driver: &Driver<'_, '_, '_>, target: &str, packet: &mut Packet, miss: &str) -> (Decision, String) {
        let mut state = self.state();
        let evidence = packet.worker.tree.take();
        let result = packet.worker.document["run_id"].as_str()
            .and_then(|run| state.begun.remove(run))
            .ok_or_else(|| "the test did not have a begun tree attempt".into())
            .and_then(|begun| begun)
            .and_then(|begun| state.finish_leaf(driver, target, packet, evidence, begun));
        match result {
            Ok(Disposition::Pass(_)) => (Decision::Miss, format!("{miss}. The test earned a tree pass")),
            Ok(Disposition::ShapeOnly) => (Decision::Miss, format!("{miss}. The test taught the question shape")),
            Ok(Disposition::Refused(_)) => (Decision::Miss, "the failing test refused its recorded key".into()),
            Ok(Disposition::Unkeyable(why) | Disposition::Quarantined(why)) | Err(why) => (Decision::Unkeyable, why),
            Ok(_) => (Decision::Unkeyable, "the test did not complete a reusable tree attempt".into()),
        }
    }

    pub(in crate::commands::run::machine::jobs) fn publish(&self) -> Result<(), String> {
        self.state().writer.take().map_or(Ok(()), |writer| writer.publish().map(|_| ()).map_err(|why| why.cause))
    }
}

impl<'s> State<'s> {
    fn finish_leaf(&mut self, driver: &Driver<'_, '_, '_>, target: &str, packet: &Packet, evidence: Option<crate::frame::worker::TreeEvidence>, begun: Begun<'s>) -> Result<Disposition, String> {
        let run = packet.worker.document["run_id"].as_str().ok_or("no exact test run was reported")?;
        let finished = now();
        let coverage = Coverage::new();
        let outcome = evidence_for(driver, target, run, packet, evidence.as_ref(), &begun.prepared);
        let Fresh { walk, counts } = match outcome {
            Ok(fresh) => fresh,
            Err(why) => {
                let attempt = begun.attempt.prepare(Outcome::Partial, &mut self.memo, &NoLease).map_err(|err| err.cause)?;
                self.writer.as_mut().ok_or("the test tree writer is missing")?.push(attempt).map_err(|err| err.cause)?;
                return Err(why);
            }
        };
        let verdict = counts.map_or(Verdict::Failed, |counts| Verdict::Passed(PassDetails {
            coverage: &coverage, counts, run, started_ms: begun.started, finished_ms: finished.max(begun.started), version: None,
        }));
        let run = Outcome::Completed(Completed {
            walk: walk.as_ref(), witness: &[], facts: &begun.prepared.facts,
            allow_old_external: true, verdict,
        });
        let attempt = begun.attempt.prepare(run, &mut self.memo, &NoLease).map_err(|why| why.cause)?;
        self.writer.as_mut().ok_or("the test tree writer is missing")?.push(attempt).map_err(|why| why.cause)
    }
}

struct Fresh {
    walk: Result<fastgate_walk::Walked, fastgate_walk::Refusal>,
    counts: Option<Counts>,
}

fn evidence_for(driver: &Driver<'_, '_, '_>, target: &str, run: &str, packet: &Packet, evidence: Option<&crate::frame::worker::TreeEvidence>, prepared: &Prepared) -> Result<Fresh, String> {
    if !matches!(packet.exit, 0 | 1) || !packet.worker.document["stopped"].is_null() {
        return Err("the test did not complete the whole selection".into());
    }
    if !driver.work.matches.and_then(|args| crate::selection::load(args).ok())
        .is_some_and(|loaded| Recipe::new(&loaded, &driver.queue.limits) == driver.recipe)
    {
        return Err("the run settings changed during the command".into());
    }
    let evidence = evidence.ok_or("the target supplied no complete narrow recording")?;
    if evidence.identity.run_id != run || evidence.identity.target != target || evidence.identity.lane != "whole" {
        return Err("the narrow recording names a different test job".into());
    }
    let logs = evidence.logs.as_ref().map_err(Clone::clone)?;
    prepared.verify_launches(logs)?;
    let counts = if packet.exit == 0 { Some(pass_counts(driver, target, packet)?) } else { None };
    Ok(Fresh { walk: fastgate_walk::walk(logs, &prepared.roots, Certified::default()), counts })
}

fn pass_counts(driver: &Driver<'_, '_, '_>, target: &str, packet: &Packet) -> Result<Counts, String> {
    if matches!(&driver.work.loaded.config.runs[target].kind, RunKind::Command { junit: true, .. }) {
        report::junit(&driver.work.loaded.root, target, None, packet)?;
    }
    let cases = &packet.worker.document["cases"];
    let passed = cases["passed"].as_u64().filter(|&n| n > 0).ok_or("the worker reported no passing cases")?;
    let skipped = cases["skipped"].as_u64().ok_or("the worker reported no skipped case count")?;
    Ok(Counts { passed, skipped, ..Counts::default() })
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).ok().and_then(|d| u64::try_from(d.as_millis()).ok()).unwrap_or(0)
}

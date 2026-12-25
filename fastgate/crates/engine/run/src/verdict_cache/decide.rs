//! Deciding whether targets reuse their verified passes, several at once.
//!
//! Snapshots of one decision run side by side on scoped threads (at most
//! `min(own threads, 8, targets)`, with no thread spawned for one target) sharing one
//! look at the checkout so each tool query runs once and each input is stamped once across all
//! targets. Store lookups, notes, decisions and pending state stay on the calling thread in the
//! asked order.
//!
//! Each matching pass is confirmed by a second look through [`Listing::next`], created only after
//! every first look has ended: it asks Git and the disk again. Any target whose inputs moved
//! between looks, or whose snapshot thread panicked, runs fresh.

use super::graph::Passes;
use super::key::{Built, action, effective_environment, settings, written_environment};
use super::miss::NO_MATCH;
use super::narrowed::{Builds, Found, Keys, Place};
use super::snapshot::unsaid::Unsaid;
use super::snapshot::{Snapshot, until};
use super::{Choice, Pending, Run, Start, Told, around, boundary, fresh};
use crate::session::ReusedPass;
use fastgate_cache::Unkeyable;
use fastgate_cache::declared::{Listing, Stamps};
use fastgate_cache::input::InputStamp;
use fastgate_cache::ordinary::{
    Lookup, PassKeys, SampleRate, SharedParts, VerdictNote, VerdictPass, VerdictScope,
    VerdictState, Within, ignored,
};
use fastgate_workspace::config::{Run as TargetRun, Step};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::sync::Arc;

/// Maximum scoped worker threads used for parallel target snapshots.
const MAX_SNAPSHOT_THREADS: usize = 8;

/// The most ignored folders and files that a note names. A person looks for one they know.
const UNWATCHED: usize = 20;

/// Why a target that always runs ran although a pass matches it.
const ONLY_KEPT: &str = "a pass matches, but the target says `reuse: false`, and only a gate with \
                         nothing else to run answers for such a target from one";
const ONLY_KEPT_NO_READS: &str = "a pass matches, but the check has no `reads`, and only a gate \
                                  with nothing else to run answers for such a target from one";

/// A reused pass and the cases its runner reported as skipped.
pub type Reused = (ReusedPass, usize);

/// What one decision found: the targets that reuse a pass, those whose matching pass was drawn for
/// a verification sample, and each snapshotted target's starting digest.
#[derive(Default)]
pub struct Decided {
    pub reused: BTreeMap<String, Reused>,
    /// What the record of each reused pass says it proved.
    pub cases: BTreeMap<String, String>,
    pub sampled: BTreeSet<String>,
    pub snapshots: BTreeMap<String, String>,
}

/// Prepared inputs for taking one target's first snapshot without touching `self.store` from a
/// worker thread.
pub(super) struct LookupJob {
    pub(super) target: String,
    pub(super) effective: Vec<(OsString, OsString)>,
    launched: BTreeMap<String, String>,
}

/// What a first look at one target found: what its fresh run needs to store a pass, and the note
/// that says what was decided.
pub(super) struct Looked {
    pub(super) target: String,
    pub(super) pending: Pending,
    pub(super) note: VerdictNote,
}

/// The checkout at one moment, and each target asked about with its snapshot then.
type Look<'a> = (
    Listing<'a>,
    Vec<LookupJob>,
    Vec<Result<Snapshot, Unkeyable>>,
);

/// A lookup that matched a verified pass, waiting for the second look that confirms it.
struct Matched {
    looked: Looked,
    pass: VerdictPass,
    place: Place,
}

pub(super) fn snapshot_width(limit: Option<usize>) -> usize {
    let cores = fastgate_base::threads::own_or_one();
    let default = cores.min(MAX_SNAPSHOT_THREADS);
    limit.map_or(default, |cap| cap.min(default))
}

/// [`fastgate_base::parallel::ordered`] for snapshot work. A panic becomes an `Err` for its own
/// item, never a silent reuse.
pub(super) fn run_parallel<T: Sync, R: Send>(
    items: &[T],
    max_threads: usize,
    work: impl Fn(&T) -> Result<R, Unkeyable> + Sync,
) -> Vec<Result<R, Unkeyable>> {
    fastgate_base::parallel::ordered(items, max_threads, work)
        .into_iter()
        .map(|outcome| {
            outcome.unwrap_or_else(|| Err(Unkeyable::new("a snapshot worker panicked".into())))
        })
        .collect()
}

/// The rate a run starts with. A test's run draws nothing by chance, so a test knows which targets
/// are reused.
pub(super) fn first_rate() -> SampleRate {
    #[cfg(feature = "test-sample")]
    if std::env::var_os("FG_TEST_RUNTIME").is_some() {
        return SampleRate::NEVER;
    }
    SampleRate::DEFAULT
}

/// Whether a test build shall draw everything that it would reuse.
pub(super) fn test_draws() -> bool {
    #[cfg(feature = "test-sample")]
    if std::env::var_os("FG_TEST_RUNTIME").is_some() {
        let mark = std::env::var_os("FG_TEST_DRAW_SAMPLES");
        return mark.is_some_and(|mark| std::path::Path::new(&mark).exists());
    }
    false
}

impl<'a> Run<'a> {
    /// In a test build, draws every match for a verification sample while the file that
    /// `FG_TEST_DRAW_SAMPLES` names exists, so a test can follow a drawn target to the worker that
    /// verifies it. The test keeps the variable's value the same on every run, because a Rust
    /// target's key holds every variable, and makes or removes the file instead.
    pub fn draw_test_samples(&mut self) {
        if test_draws() {
            self.sample_every_match();
        }
    }

    /// Decides each of `asked`, a target and the environment it runs with. A target that cannot
    /// reuse a pass keeps the note that says why, and a fresh run of it stores what it proves.
    pub fn decide_all(&mut self, asked: &[(String, BTreeMap<String, String>)]) -> Decided {
        self.decide_all_with(asked, || {})
    }

    pub(super) fn decide_all_with(
        &mut self,
        asked: &[(String, BTreeMap<String, String>)],
        between_looks: impl FnOnce(),
    ) -> Decided {
        self.decide_batch(asked, &BTreeSet::new(), between_looks)
    }

    pub(super) fn decide_batch(
        &mut self,
        asked: &[(String, BTreeMap<String, String>)],
        multiple: &BTreeSet<String>,
        between_looks: impl FnOnce(),
    ) -> Decided {
        let _timer = fastgate_base::trace::span("cache_decide_all");
        let mut decided = Decided::default();
        if !self.config_matches() {
            for (target, _) in asked {
                self.refuse(target, "the config changed before verdict lookup");
            }
            return decided;
        }
        self.graph_prepare();
        if multiple.is_empty() && self.try_apply_handoff(asked, &mut decided) {
            return decided;
        }
        // Each pass found is confirmed by a later look before it is reused.
        let (lookups, jobs, taken) = match self.look(asked, true, true) {
            Ok(look) => look,
            Err(why) => {
                for (target, _) in asked {
                    self.refuse(target, why.0.clone());
                }
                return decided;
            }
        };
        let looked = jobs.into_iter().zip(taken);
        let mut matched = self.look_up_all(looked, &lookups, &mut decided.snapshots, multiple);
        self.tell_no_blocks();
        // Only a pass that a run can repeat is drawn, and none of a target that always runs,
        // because every other gate runs it anyway.
        let others = matched.extract_if(.., |found| {
            !found.place.checkable || self.always_runs(&found.looked.target)
        });
        let others: Vec<_> = others.collect();
        if self.shadow.is_none()
            && let Some(place) = self.checks.draw(matched.len())
        {
            let Matched { looked, pass, .. } = matched.remove(place);
            self.graph_ask(&looked, Passes::Match(None), lookups.stamps());
            self.verify(looked, pass);
        }
        for target in asked.iter().map(|(target, _)| target) {
            if self
                .pending
                .get(target)
                .is_some_and(|p| p.choice.sampled.is_some())
            {
                decided.sampled.insert(target.clone());
            }
        }
        matched.extend(others);
        if !matched.is_empty() {
            between_looks();
            self.confirm_all(matched, lookups, &mut decided);
        }
        self.graph_learned();
        decided
    }

    /// Takes only the starting snapshot digest of each target in `asked`, sharing one listing and
    /// touching no cached verdicts. Used by shadow mode and serial runs, where targets still need
    /// starting snapshots to guard shared builds.
    pub fn snapshots(
        &mut self,
        asked: &[(String, BTreeMap<String, String>)],
    ) -> BTreeMap<String, String> {
        self.digests(asked, false)
    }

    /// The digests that [`Self::snapshots`] gives. With `after_steps` the look comes right after
    /// the steps of each target, and what they may have read counts from here on as it finds it.
    pub(super) fn digests(
        &mut self,
        asked: &[(String, BTreeMap<String, String>)],
        after_steps: bool,
    ) -> BTreeMap<String, String> {
        let mut digests = BTreeMap::new();
        if !self.config_matches() {
            return digests;
        }
        let Ok((_, jobs, taken)) = self.look(asked, false, after_steps) else {
            return digests;
        };
        for (job, outcome) in jobs.into_iter().zip(taken) {
            let Ok(before) = outcome else { continue };
            self.note_start(&job.target, &before, &mut digests);
            let found = before.unsaid.map(|unsaid| (job.target, unsaid.found));
            self.after_steps.extend(found);
        }
        digests
    }

    /// The first look at each of `asked`: the checkout now, and the snapshot of each target at that
    /// moment, as [`Self::take`] says of `with_steps`. When a tool that a target needs is not
    /// installed yet, the run installs it and looks again, so what it keys is what it starts.
    fn look(
        &mut self,
        asked: &[(String, BTreeMap<String, String>)],
        confirmed: bool,
        with_steps: bool,
    ) -> Result<Look<'a>, Unkeyable> {
        let listing = self.moment(asked, confirmed)?;
        let jobs = self.prepare_jobs(asked);
        let taken = self.take(&jobs, &listing, with_steps);
        let starts = !self.selecting && taken.iter().any(Result::is_err);
        let tell = |why| {
            self.tells_tools
                .iter()
                .for_each(|tell| tell(String::clone(&why)))
        };
        if !starts || !self.answers.install_missing(&tell) {
            return Ok((listing, jobs, taken));
        }
        self.take_preparation();
        let listing = self.moment(asked, confirmed)?;
        let taken = self.take(&jobs, &listing, with_steps);
        Ok((listing, jobs, taken))
    }

    pub(super) fn prepare_jobs(
        &self,
        asked: &[(String, BTreeMap<String, String>)],
    ) -> Vec<LookupJob> {
        asked
            .iter()
            .map(|(target, environment)| {
                let own = &self.loaded.config.runs[target].env;
                let effective = effective_environment(environment, own);
                LookupJob {
                    target: target.clone(),
                    effective,
                    launched: environment.clone(),
                }
            })
            .collect()
    }

    /// The checkout now. A later decision of one run asks what moved since the one before, and
    /// shares its look when nothing did. `confirmed` says that a later look confirms every answer
    /// taken from this one, as for a pass that is reused.
    pub(super) fn moment(
        &mut self,
        asked: &[(String, BTreeMap<String, String>)],
        confirmed: bool,
    ) -> Result<Listing<'a>, Unkeyable> {
        let place = Arc::clone(&self.place);
        let names = || asked.iter().map(|(name, _)| name.as_str());
        let project = &self.loaded.project;
        let listing = match self.files.take() {
            None if self.checked.is_empty() => {
                Listing::look_scoped(place, until(), project, names(), confirmed)
            }
            None => Listing::look(place, until(), confirmed),
            Some(files) if self.checked.is_empty() => {
                Listing::after_scoped(place, &files, until(), project, names(), confirmed)
            }
            Some(files) => Listing::after(place, &files, until()),
        }?;
        self.files = Some(Arc::clone(listing.files()));
        Ok(listing)
    }

    /// The snapshot of each of `jobs`, side by side, at the moment of `listing`. A pass is keyed by
    /// it only when it was taken `with_steps`, with the ignored files that a step may read.
    pub(super) fn take(
        &mut self,
        jobs: &[LookupJob],
        listing: &Listing<'_>,
        with_steps: bool,
    ) -> Vec<Result<Snapshot, Unkeyable>> {
        self.observe_resources(jobs.iter().map(|j| j.target.as_str()));
        self.observe_recipes(jobs.iter().map(|j| j.target.as_str()));
        let mut reader = self.reader();
        reader.after_steps = with_steps.then_some(&self.after_steps);
        let preparing = self.revisions.is_some();
        let taken = run_parallel(jobs, self.snapshot_width(), |job| {
            let _snap = fastgate_base::trace::target_span("cache_before_snapshot", &job.target);
            let mut refusal = None;
            let snapshot = reader.snapshot(
                &job.target,
                &job.effective,
                &job.launched,
                listing,
                preparing.then_some(&mut refusal),
            )?;
            // Hashing the state of many files takes a while, so no target waits for another's.
            snapshot.key();
            Ok((snapshot, refusal))
        });
        let taken: Vec<_> = jobs
            .iter()
            .zip(taken)
            .map(|(job, outcome)| {
                self.observe_preparation(&job.target, outcome.as_ref().map(|(s, _)| s));
                if let Ok((before, _)) = &outcome {
                    self.note_unbuilt(&job.target, before);
                    self.builds
                        .insert(job.target.clone(), before.builds.clone());
                }
                // The checkout proof is independent of a refusal to reuse.
                // Never let a refused snapshot reach the pass store.
                let (snapshot, refusal) = outcome?;
                refusal.map_or(Ok(snapshot), Err)
            })
            .collect();
        let inputs = taken.iter().flatten().map(Snapshot::inputs);
        let (known, root) = (&self.place.hints, &self.loaded.root);
        // A read audit keeps nothing a later run reads, the stamps that save a read included.
        if !self.audit
            && !self.selecting
            && let Some(hints) = self.store.keep_hints(root, known, inputs)
        {
            Arc::make_mut(&mut self.place).hints = hints;
        }
        taken
    }

    /// What the first look at every asked target finds in the store. Store lookups and state
    /// updates stay on the calling thread in `asked` order. Returns the matches waiting for their
    /// second look.
    fn look_up_all(
        &mut self,
        looked: impl Iterator<Item = (LookupJob, Result<Snapshot, Unkeyable>)>,
        lookups: &Listing<'a>,
        snapshots: &mut BTreeMap<String, String>,
        multiple: &BTreeSet<String>,
    ) -> Vec<Matched> {
        let mut matched = Vec::new();
        for (job, outcome) in looked {
            // A shared part needed its file proof above. Never look up
            // a pass on behalf of either of its two parents.
            if multiple.contains(&job.target) {
                continue;
            }
            match self.finish_lookup(job, outcome, lookups, snapshots) {
                Ok(Some(found)) => matched.push(found),
                Ok(None) => {}
                Err((target, why)) => self.refuse(&target, why),
            }
        }
        matched
    }

    /// The second look at every match, side by side through a fresh listing made after every first
    /// look ended, then the config and each target's cache generation, read once more.
    fn confirm_all(&mut self, matched: Vec<Matched>, lookups: Listing<'a>, decided: &mut Decided) {
        let since = fastgate_base::fs::file::stamped_now();
        self.answers.begin_confirmation();
        let confirmations = match lookups.next(until()) {
            Ok(confirmations) => confirmations,
            Err(why) => {
                self.answers.discard_confirmation();
                for found in matched {
                    self.refuse(&found.looked.target, why.0.clone());
                }
                return;
            }
        };
        self.observe_resources(matched.iter().map(|m| m.looked.target.as_str()));
        self.observe_recipes(matched.iter().map(|m| m.looked.target.as_str()));
        let reader = self.reader();
        let redactor = self.redactor();
        let outcomes = run_parallel(&matched, self.snapshot_width(), |found| {
            let looked = &found.looked;
            let _snap = fastgate_base::trace::target_span("cache_confirm_snapshot", &looked.target);
            let pending = &looked.pending;
            let after = reader.snapshot(
                &looked.target,
                &pending.environment,
                &pending.launched,
                &confirmations,
                None,
            )?;
            pending
                .before
                .verify_unchanged(&after, None, redactor, &|_| None)
        });
        let mut confirmed = Vec::new();
        let mut changed = false;
        for (found, outcome) in matched.into_iter().zip(outcomes) {
            match outcome {
                Ok(()) => confirmed.push(found),
                Err(why) => {
                    changed = true;
                    self.refuse(&found.looked.target, why.0);
                }
            }
        }
        // One config check after every second look covers each of them.
        let config = !confirmed.is_empty() && self.config_matches();
        let passes = self.passes();
        // A plan leaves a target out only for a pass that this checkout made itself.
        let made = match self.selecting {
            true => Within::Checkout,
            false => Within::Project,
        };
        let by_graph = self.graph_confirms(confirmations.stamps());
        let outcomes = run_parallel(&confirmed, self.snapshot_width(), |found| {
            if !config {
                return Err(Unkeyable::new("the config changed during lookup".into()));
            }
            let pending = &found.looked.pending;
            if let Some(by) = &found.place.by_graph {
                return by_graph.look(pending, by).map_err(Unkeyable::new);
            }
            let keys = PassKeys {
                pass: &found.place.key,
                failed: &pending.choice.failed,
            };
            passes
                .accept(&pending.attempt, keys, made, confirmations.stamps())
                .map_err(Unkeyable::new)
        });
        let taken = confirmed
            .iter()
            .zip(&outcomes)
            .filter_map(|(found, outcome)| {
                let by = found.place.by_graph.as_deref()?;
                outcome.is_ok().then_some((&found.looked.pending, by))
            });
        let taken: Vec<_> = taken.collect();
        let mut accepted = by_graph
            .accept(passes, &taken, self.snapshot_width())
            .into_iter();
        for (found, outcome) in confirmed.into_iter().zip(outcomes) {
            let outcome = outcome.and_then(|artifacts| match found.place.by_graph {
                Some(_) => accepted.next().expect("one for each").map(|()| artifacts),
                None => Ok(artifacts),
            });
            let artifacts = match outcome {
                Ok(artifacts) => artifacts,
                Err(why) => {
                    changed = true;
                    self.refuse(&found.looked.target, why.0);
                    continue;
                }
            };
            let target = found.looked.target.clone();
            let cases = found.pass.cases.exact.clone();
            match self.settle(found, (&artifacts, since), confirmations.stamps()) {
                Some(reused) => {
                    decided.cases.insert(target.clone(), cases);
                    decided.reused.insert(target, reused);
                }
                None => {
                    decided.sampled.insert(target);
                }
            }
        }
        if changed {
            // Discard settled probes from a changed snapshot while preserving coordinator records.
            self.answers.discard_confirmation();
        }
    }

    /// What `steps` inherit under the own `env` of `run`. Each step's environment is read once per
    /// run. `None` when it cannot be read, so the target has no key and runs fresh.
    pub(super) fn inherits(
        &self,
        run: &TargetRun,
        steps: &[(&str, &Step)],
    ) -> Option<around::Inherits> {
        let reader = self.reader();
        around::inherits(run, steps, |name, step| reader.step_environment(name, step)).ok()
    }

    /// Where every key of the run is made: the checkout, the repository's shared Git directory and
    /// the project's place in it.
    pub(super) fn scope(&self) -> VerdictScope<'_> {
        VerdictScope {
            root: &self.loaded.root,
            common_git_dir: &self.common_git_dir,
            project_prefix: &self.place.repo.prefix,
        }
    }

    /// The keys of `target` as `before` finds it. `None` for a target whose parts each keep their
    /// own, and where nobody could read the ignored files that a step may read.
    pub(super) fn keys(
        &self,
        target: &str,
        environment: &[(OsString, OsString)],
        before: &Snapshot,
    ) -> Option<Keys> {
        let run = &self.loaded.config.runs[target];
        let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
        let steps = around::steps(&self.loaded.config, above, run);
        let inherits = self.inherits(run, &steps)?;
        let environment = written_environment(self.loaded, target, environment);
        let mut facts = before.facts().to_vec();
        if let Some(unsaid) = &before.unsaid {
            facts.push((
                ignored::STEPS.to_owned(),
                unsaid.found.content.clone().ok()?,
            ));
        }
        let shared = SharedParts {
            environment: &environment,
            configs: &self.configs,
            inputs: before.inputs().stamps(),
            whole: Some(before.inputs().whole()),
            facts: &facts,
        };
        // Every key below differs only in its action, its settings and the filter, so the rest is
        // hashed once.
        let hashed = self.store.keyed_inputs(self.scope(), shared);
        let keyed = |run, built, chosen: &[u8]| {
            let action = action(self.loaded, (target, run), (&steps, &inherits), built)?;
            Some(hashed.key(target, &action, &settings(self.loaded, target, run), chosen))
        };
        let part = self.scoped.get(target);
        let builds = |run, chosen: &[u8]| {
            let grouped = Built::either(run).then(|| keyed(run, Built::Group, chosen));
            Some(Builds {
                alone: keyed(run, Built::Alone, chosen)?,
                grouped: grouped.flatten(),
                only_grouped: Built::only_grouped(run),
            })
        };
        let chosen = self.filters.key(target);
        let narrowed = part.is_some() || !chosen.is_empty();
        let mut keys = Keys {
            own: builds(part.unwrap_or(run), &chosen)?,
            whole: narrowed.then(|| builds(run, &[])).flatten(),
            tests_from: before.tests_from,
            failed: match self.always_runs(target) {
                true => self.always_failed(target),
                false => {
                    let check = self.checked.get(target);
                    keyed(check.map_or(run, |check| &check.failed), Built::Any, &[])?
                }
            },
        };
        let failed = keys.failed.clone();
        self.passes().since_failure(keys.passes_mut(), &failed);
        Some(keys)
    }

    /// Keys one target's first snapshot and queries the store on the calling thread. A miss, or a
    /// match drawn for a sample outside shadow mode, is decided here.
    fn finish_lookup(
        &mut self,
        job: LookupJob,
        outcome: Result<Snapshot, Unkeyable>,
        listing: &Listing<'_>,
        snapshots: &mut BTreeMap<String, String>,
    ) -> Result<Option<Matched>, (String, String)> {
        let LookupJob {
            target,
            effective: environment,
            launched,
            ..
        } = job;
        let before = match outcome {
            Ok(before) => before,
            Err(why) => {
                self.warn_unanswered(&target, &why.0);
                return Err((target, why.0));
            }
        };
        self.read.insert(target.clone());
        self.warn_computed(&target, &before.computed);
        self.warn_wrapped(&target, before.wrapped.as_ref());
        if let Some(why) = before.unsaid.as_ref().and_then(Unsaid::refusal) {
            return Err((target, why));
        }
        let Some(mut keys) = self.keys(&target, &environment, &before) else {
            return Err((target, "each part keeps its own pass".into()));
        };
        self.note_start(&target, &before, snapshots);
        let sample = match self.always_runs(&target) {
            true => SampleRate::NEVER,
            false => self.checks.rate(self.drawn.contains(&target)),
        };
        let Found {
            attempt,
            decision,
            place,
        } = match self.find(&target, &keys, listing.stamps(), sample) {
            Ok(found) => found,
            Err(why) => {
                self.refuse_known(target, why, &keys.failed);
                return Ok(None);
            }
        };
        let of = self.part(&target).map(|part| format!(" of {part}"));
        let of = of.unwrap_or_default();
        let kept = self.only_keeps(&target) && matches!(decision, Lookup::Hit(_));
        let refused = decision.refused();
        let mut note = fresh(&match refused {
            _ if kept => before.draft.clone().unwrap_or_else(|| {
                if super::always::missing_reads(self.loaded, &target) {
                    ONLY_KEPT_NO_READS.to_owned()
                } else {
                    ONLY_KEPT.to_owned()
                }
            }),
            Some(why) => format!("the matching pass{of} was not used: {why}"),
            None => format!("{NO_MATCH}{of}"),
        });
        let missed = matches!(decision, Lookup::Miss(_)) && refused.is_none();
        let tried: Vec<_> = keys.passes().collect();
        self.note_changes(&mut note, &target, &tried, missed);
        let unwatched = before.inputs().whole().unwatched();
        for path in unwatched.iter().take(UNWATCHED) {
            match self.visible_ignored(path) {
                Some(name) => note.unwatched.push(name),
                None => note.protected_unwatched += 1,
            }
        }
        let builds = keys.answering();
        let whole = keys.whole.take();
        let mut looked = Looked {
            target,
            pending: Pending {
                choice: Choice {
                    builds,
                    missed: matches!(decision, Lookup::Miss(_)),
                    matched: matches!(decision, Lookup::Hit(_) | Lookup::Sample(_)),
                    key: keys.own.alone,
                    grouped: keys.own.grouped,
                    taken_back: self.store.taken_back(keys.failed.target()),
                    failed: keys.failed,
                    sampled: None,
                },
                watch: boundary::Watch::Idle,
                observed: Vec::new(),
                learned: boundary::Recorded::default(),
                unread: false,
                attempt,
                before,
                start: Start::Looked,
                started: None,
                environment,
                launched,
            },
            note,
        };
        let look = (listing.stamps(), sample);
        let found = self.graph_decision(&mut looked, (decision, place), whole.as_ref(), look);
        let (decision, place) = found;
        Ok(self.sort(looked, decision, (place, listing.stamps())))
    }

    /// A first look's match, which waits for its second look, or else the decision kept: a miss,
    /// or outside shadow mode a match drawn for a sample. Shadow mode checks a match as a hit
    /// would, then runs fresh to compare.
    fn sort(
        &mut self,
        mut looked: Looked,
        decision: Lookup<VerdictPass>,
        (place, stamps): (Place, &Arc<Stamps>),
    ) -> Option<Matched> {
        // A read audit runs every target fresh, whatever the store holds.
        if self.audit
            || self.preparation.contains_key(&looked.target)
            || self.only_keeps(&looked.target)
        {
            self.wait(looked, None);
            return None;
        }
        if !self.confirms
            && let Some(why) = looked.pending.before.draft.take()
        {
            looked.note.why = why;
            // The pass that matches and answers nothing for this reason alone. A person hears of that.
            if let Lookup::Hit(pass) | Lookup::Sample(pass) = &decision {
                looked.note.origin = Some(pass.origin.clone());
            }
            self.graph_ask(&looked, Passes::Run, stamps);
            self.wait(looked, None);
            return None;
        }
        match decision {
            Lookup::Sample(pass) if self.shadow.is_none() => {
                self.graph_ask(&looked, Passes::Match(None), stamps);
                self.verify(looked, pass);
                None
            }
            Lookup::Hit(pass) | Lookup::Sample(pass) => Some(Matched {
                looked,
                pass,
                place,
            }),
            _ => {
                self.graph_ask(&looked, Passes::Run, stamps);
                self.wait(looked, None);
                None
            }
        }
    }

    /// Runs the target fresh although `pass` matches, to compare the two.
    fn verify(&mut self, mut looked: Looked, pass: VerdictPass) {
        looked.note.state = VerdictState::Sampled;
        looked.note.why = "a fresh run was selected to verify a matching pass".into();
        looked.note.origin = Some(pass.origin.clone());
        self.wait(looked, Some(pass));
    }

    /// Emits each `COMPUTED_PROGRAM` warning in `computed` once on this run, unless `target` always
    /// runs, because then it already has what the warning offers.
    pub(super) fn warn_computed(&mut self, target: &str, computed: &BTreeSet<String>) {
        if self.always_runs(target) {
            return;
        }
        for cause in computed {
            self.warn_once(&fastgate_diag::codes::select::COMPUTED_PROGRAM, cause);
        }
    }

    /// Warns of `cause` when nothing said the same before.
    pub(super) fn warn_once(&mut self, code: &'static fastgate_diag::Code, cause: &str) {
        self.warn_waited(code, (cause, None), None);
    }

    /// As [`Self::warn_once`], of something that the run waited for in vain, for so many
    /// milliseconds in all.
    fn warn_waited(
        &mut self,
        code: &'static fastgate_diag::Code,
        (cause, next): (&str, Option<&str>),
        waited_ms: Option<u64>,
    ) {
        let mask = super::run_redactor(&self.loaded.config, None);
        let cause = mask.apply(cause);
        match self.wrong.iter_mut().find(|d| d.cause == cause) {
            Some(said) => said.waited_ms = said.waited_ms.max(waited_ms),
            None => self.wrong.push(fastgate_diag::Diagnostic {
                waited_ms,
                next: next.filter(|it| mask.apply(it) == *it).map(str::to_owned),
                ..fastgate_diag::Diagnostic::warning(code, cause)
            }),
        }
    }

    /// Tells once of a tool that did not answer for the reason `why`, in a run that then stores no
    /// pass of `target`.
    fn warn_unanswered(&mut self, target: &str, why: &str) {
        if let Some(told) = self.answers.said_instead(why) {
            let waited = self.answers.waits().took(why);
            self.tell_unanswered(target, (why, &told), waited);
        }
    }

    pub(super) fn tell_unanswered(
        &mut self,
        target: &str,
        (why, told): (&str, &Told),
        waited_ms: Option<u64>,
    ) {
        if self.selecting || self.always_runs(target) {
            return;
        }
        let code = &fastgate_diag::codes::select::TOOL_UNANSWERED;
        let cause = (&format!("{why}{told}")[..], told.next.as_deref());
        self.warn_waited(code, cause, waited_ms);
    }

    /// Keeps the note of a target that runs fresh, and what its run needs to store the pass it
    /// proves, or to compare with `sampled`, the matching pass it verifies.
    pub(super) fn wait(&mut self, looked: Looked, sampled: Option<VerdictPass>) {
        let Looked {
            target,
            mut pending,
            mut note,
        } = looked;
        note.why.push_str(&pending.before.data_note);
        pending.choice.sampled = sampled;
        if self.selecting {
            return;
        }
        self.plan_watch(&target, &mut pending);
        // A read audit reports what a pass would count with no record: it reads none.
        if !self.audit {
            self.look_learned(&target, &mut pending);
        }
        note.told.work = self.work(&target, &pending.choice.failed);
        self.decisions
            .insert(target.clone(), (Some(pending.choice.key.clone()), note));
        self.pending.insert(target, pending);
    }

    /// A confirmed match: reused, or in shadow mode run fresh to compare with it. The checkout that
    /// reuses a pass of another one, or of an earlier state, records what that pass counts here.
    fn settle(
        &mut self,
        found: Matched,
        (artifacts, since): (&[InputStamp], (i64, i64)),
        stamps: &Arc<Stamps>,
    ) -> Option<Reused> {
        let Matched {
            mut looked,
            pass,
            place: Place { key, whole, .. },
        } = found;
        looked.note.origin = Some(pass.origin.clone());
        let evidence = self.store.evidence(&self.loaded.root, artifacts);
        self.graph_ask(&looked, Passes::Match(Some(evidence)), stamps);
        if let Some(ledger) = self.shadow.as_mut() {
            looked.note.state = VerdictState::Sampled;
            looked.note.why = "shadow mode: a matching verified pass was found, and the target \
                               runs fresh to check it"
                .into();
            ledger.would_reuse(&looked.target, &pass.origin);
            self.wait(looked, Some(pass));
            return None;
        }
        if !self.selecting && !self.checked.contains_key(&looked.target) {
            self.warn_platform_once();
        }
        let Looked {
            target,
            pending,
            mut note,
        } = looked;
        note.state = VerdictState::Reused;
        note.why = "the action, tools, environment and inputs match a verified pass".into();
        if let Some(part) = self.part(&target) {
            note.why.push_str(&match whole {
                true => format!(" of the whole target, which covers {part}"),
                false => format!(" of {part} alone, not of the whole target"),
            });
        }
        note.why.push_str(&pending.before.data_note);
        let chosen = self.chosen(&target, &pass);
        // What a run of the whole target counts is said by its own passes alone.
        if chosen.is_none() {
            if let Some(ignored) = pending.before.ignored() {
                self.store
                    .bind_ignored(&mut note, &key, ignored, &pass.origin);
            }
            let place = (self.loaded.root.as_path(), target.as_str());
            let known = || self.store.counted(place.0, place.1);
            let named = note.ignored_pass.as_ref();
            if !self.selecting && !known().is_some_and(|record| record.speaks_for(named)) {
                let (of, opened) = ((place.1, &pending.before), BTreeSet::new());
                let record = self.record(of, (artifacts, opened), since, named.cloned());
                // Where nothing can be written, the pass still answers for this run, and the
                // record of another pass speaks for none.
                let _ = self.store.keep_counted(place, &record, || Some(()));
            }
        }
        note.told.work = self.work(&target, &pending.choice.failed);
        note.told.evidence = Some(evidence);
        self.decisions.insert(target, (Some(key), note));
        let reused = ReusedPass {
            origin: pass.origin,
            passed: pass.counts.passed.get(),
            after_steps: (pending.before.unsaid).and_then(|unsaid| unsaid.found.content.ok()),
            chosen,
        };
        Some((reused, pass.counts.skipped))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_fails_its_own_item_only() {
        for threads in [1, 4] {
            let out = run_parallel(&[0, 1, 2, 3], threads, |item| {
                assert_ne!(*item, 1, "simulated");
                Ok(*item)
            });
            let kept: Vec<Option<i32>> = out.into_iter().map(Result::ok).collect();
            assert_eq!(kept, [Some(0), None, Some(2), Some(3)]);
        }
    }
}

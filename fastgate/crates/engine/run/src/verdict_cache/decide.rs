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

use super::key::{Built, action, effective_environment, settings, written_environment};
use super::miss::{CHECKS, NO_MATCH, say_unused};
use super::narrowed::{Builds, Keys, Place};
use super::snapshot::{Snapshot, until};
use super::{Choice, Pending, Run, Told, boundary, fresh};
use crate::session::ReusedPass;
use fastgate_base::no_pass;
use fastgate_cache::Unkeyable;
use fastgate_cache::declared::Listing;
use fastgate_cache::graph::Reply;
use fastgate_cache::input::InputStamp;
use fastgate_cache::ordinary::{
    SampleRate, SharedParts, VerdictNote, VerdictPass, VerdictScope, VerdictState,
};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::sync::Arc;

/// Maximum scoped worker threads used for parallel target snapshots.
const MAX_SNAPSHOT_THREADS: usize = 8;

/// The most ignored folders and files that a note names. A person looks for one they know.
const UNWATCHED: usize = 20;

/// A reused pass and the cases its runner reported as skipped.
pub type Reused = (ReusedPass, usize);

/// What one decision found: the targets that reuse a pass, those whose matching pass was drawn for
/// a verification sample, and each snapshotted target's starting digest.
#[derive(Default)]
pub struct Decided {
    pub reused: BTreeMap<String, Reused>,
    /// What the record of each reused pass says it proved.
    pub cases: BTreeMap<String, String>,
    /// Ignored files matched by a reused target's `reads` globs, relative to the project folder.
    pub glob_reads: BTreeMap<String, Vec<String>>,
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
            outcome.unwrap_or_else(|| {
                let why = "fastgate failed on a bug of its own while it looked at the files of the \
                           target. Report this with the output of `fastgate --version`";
                Err(Unkeyable::new(why.into()))
            })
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
        let _timer = fastgate_base::trace::span("cache_decide_all");
        let mut decided = Decided::default();
        if !self.config_matches() {
            let named = self.moved_config();
            let why = format!("the config changed before the run looked for a pass{named}");
            for (target, _) in asked {
                self.refuse(target, why.clone());
            }
            return decided;
        }
        self.graph_prepare();
        if self.try_apply_handoff(asked, &mut decided) {
            return decided;
        }
        // Each pass found is confirmed by a later look before it is reused.
        let (lookups, jobs, taken) = match self.look(asked, true) {
            Ok(look) => look,
            Err(why) => {
                for (target, _) in asked {
                    self.refuse(target, why.0.clone());
                }
                return decided;
            }
        };
        let looked = jobs.into_iter().zip(taken);
        let mut matched = self.look_up_all(looked, &lookups, &mut decided.snapshots);
        // Only a pass that a run can repeat is drawn, and none of a target that always runs,
        // because every other gate runs it anyway.
        let others = matched.extract_if(.., |found| {
            !found.place.checkable || self.always_runs(&found.looked.target)
        });
        let others: Vec<_> = others.collect();
        if let Some(place) = self.draw_match(&matched) {
            let Matched { looked, pass, .. } = matched.remove(place);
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
        self.settle_programs(asked, &decided);
        decided
    }

    /// Confirm the command passes a gate already settled before admission. Read the
    /// inputs anew and require the same work, result and evidence under one graph view.
    /// Any doubt returns the gate to its ordinary two looks on each rung.
    /// Only a gate that checks the whole checkout again can offer its opening list.
    pub fn confirm_commands(
        mut self,
        asked: &[super::Asked],
        earlier: &super::Answered,
        confirmed_by_gate: bool,
    ) -> bool {
        if asked.len() != earlier.passes.len() || !self.config_matches() {
            return false;
        }
        self.checks = super::check::Checks::Drawn;
        self.graph_prepare();
        let Ok((listing, jobs, taken)) = self.look(asked, confirmed_by_gate) else {
            return false;
        };
        let mut keys = BTreeMap::new();
        let matches = self.look_up_all(jobs.into_iter().zip(taken), &listing, &mut keys);
        let same = |found: &Matched| {
            let name = &found.looked.target;
            let Some(old) = earlier.passes.get(name) else {
                return false;
            };
            let work = self.work(name, &found.looked.pending.choice.failed);
            let stamps = &found.place.by_graph.answer.artifacts;
            let evidence = self.store.evidence(&self.loaded.root, stamps);
            work.is_some()
                && old.told.work == work
                && old.told.evidence == Some(evidence)
                && old.pass.origin == found.pass.origin
                && old.snapshot.is_some()
                && old.snapshot.as_ref() == keys.get(name)
        };
        if matches.len() != asked.len() || !matches.iter().all(same) || !self.config_matches() {
            return false;
        }
        let graph = self.graph_confirms(listing.stamps());
        let taken: Vec<_> = matches.iter().map(|m| m.place.by_graph.as_ref()).collect();
        graph.accept(&taken).iter().all(Result::is_ok)
    }

    /// A gate asks about command units in rung order. Each rung still has its own
    /// chance of a verification run, up to the first one that needs it.
    fn draw_match(&mut self, matches: &[Matched]) -> Option<usize> {
        if self.always != super::Always::Answers {
            return self.checks.draw(matches.len());
        }
        let turn = |m: &Matched| {
            let targets = &self.loaded.config.model.targets;
            targets.get(&m.looked.target).map(|t| t.rung.turn())
        };
        let checks = self.checks;
        let mut offset = 0;
        for group in matches.chunk_by(|a, b| turn(a) == turn(b)) {
            self.checks = checks;
            if let Some(at) = self.checks.draw(group.len()) {
                return Some(offset + at);
            }
            offset += group.len();
        }
        None
    }

    /// Takes only the starting snapshot digest of each target in `asked`, sharing one listing and
    /// touching no cached verdicts. Used by serial runs, where targets still need
    /// starting snapshots to guard shared builds.
    pub fn snapshots(
        &mut self,
        asked: &[(String, BTreeMap<String, String>)],
    ) -> BTreeMap<String, String> {
        let mut digests = BTreeMap::new();
        if !self.config_matches() {
            return digests;
        }
        let Ok((_, jobs, taken)) = self.look(asked, false) else {
            return digests;
        };
        for (job, outcome) in jobs.into_iter().zip(taken) {
            let Ok(before) = outcome else { continue };
            self.note_start(&job.target, &before, &mut digests);
        }
        digests
    }

    /// The first look at each of `asked`: the checkout now, and the snapshot of each target at that
    /// moment. When a tool that a target needs is not installed yet, the run installs it and looks
    /// again, so what it keys is what it starts.
    fn look(
        &mut self,
        asked: &[(String, BTreeMap<String, String>)],
        confirmed: bool,
    ) -> Result<Look<'a>, Unkeyable> {
        let listing = self.moment(asked, confirmed)?;
        let jobs = self.prepare_jobs(asked);
        let taken = self.take(&jobs, &listing);
        let starts = !self.selecting && taken.iter().any(Result::is_err);
        let tell = |why| {
            self.tells_tools
                .iter()
                .for_each(|tell| tell(String::clone(&why)))
        };
        if !starts || !self.answers.install_missing(&tell) {
            return Ok((listing, jobs, taken));
        }
        let listing = self.moment(asked, confirmed)?;
        let taken = self.take(&jobs, &listing);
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

    /// The snapshot of each of `jobs`, side by side, at the moment of `listing`.
    pub(super) fn take(
        &mut self,
        jobs: &[LookupJob],
        listing: &Listing<'_>,
    ) -> Vec<Result<Snapshot, Unkeyable>> {
        self.observe_resources(jobs.iter().map(|j| j.target.as_str()));
        self.observe_recipes(jobs.iter().map(|j| j.target.as_str()));
        let reader = self.reader();
        let taken = run_parallel(jobs, self.snapshot_width(), |job| {
            let _snap = fastgate_base::trace::target_span("cache_before_snapshot", &job.target);
            let snapshot = reader.snapshot(&job.target, &job.effective, &job.launched, listing)?;
            // Hashing the state of many files takes a while, so no target waits for another's.
            snapshot.key();
            Ok(snapshot)
        });
        for (job, outcome) in jobs.iter().zip(&taken) {
            if let Ok(before) = outcome {
                self.note_unbuilt(&job.target, before);
            }
        }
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
    ) -> Vec<Matched> {
        let mut matched = Vec::new();
        for (job, outcome) in looked {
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
        self.languages.refresh_builds();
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
            )?;
            pending.before.verify_confirmed(&after, redactor, &|_| None)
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
        let unlike = (!confirmed.is_empty() && !self.config_matches()).then(|| {
            format!(
                "the config changed during the lookup{}",
                self.moved_config()
            )
        });
        let by_graph = self.graph_confirms(confirmations.stamps());
        let outcomes = run_parallel(&confirmed, self.snapshot_width(), |found| {
            if let Some(why) = &unlike {
                return Err(Unkeyable::new(why.clone()));
            }
            by_graph.look(&found.place.by_graph).map_err(Unkeyable::new)
        });
        let taken: Vec<_> = confirmed
            .iter()
            .zip(&outcomes)
            .filter_map(|(found, outcome)| outcome.is_ok().then_some(found.place.by_graph.as_ref()))
            .collect();
        let mut accepted = by_graph.accept(&taken).into_iter();
        for (found, outcome) in confirmed.into_iter().zip(outcomes) {
            let outcome = outcome
                .and_then(|artifacts| accepted.next().expect("one for each").map(|()| artifacts));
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
            let glob_reads = found.looked.pending.before.ignored().read_files();
            let reused = self.settle(found, (&artifacts, since));
            if !glob_reads.is_empty() {
                decided.glob_reads.insert(target.clone(), glob_reads);
            }
            decided.cases.insert(target.clone(), cases);
            decided.reused.insert(target, reused);
        }
        if changed {
            // Discard settled probes from a changed snapshot while preserving coordinator records.
            self.answers.discard_confirmation();
        }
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
    /// own.
    pub(super) fn keys(
        &self,
        target: &str,
        environment: &[(OsString, OsString)],
        before: &Snapshot,
    ) -> Option<Keys> {
        let run = &self.loaded.config.runs[target];
        let environment = written_environment(self.loaded, target, environment);
        let shared = SharedParts {
            environment: &environment,
            inputs: before.inputs().stamps(),
            whole: Some(before.inputs().whole()),
            facts: before.facts(),
        };
        // Every key below differs only in its action, its settings and the filter, so the rest is
        // hashed once.
        let hashed = self.store.keyed_inputs(self.scope(), shared);
        let keyed = |run, built, chosen: &[u8]| {
            let action = action(self.loaded, (target, run), built)?;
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
        let keys = Keys {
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
        Some(keys)
    }

    /// Keys one target's first snapshot and queries the store on the calling thread. A miss, or a
    /// match drawn for a sample, is decided here.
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
        let Some(mut keys) = self.keys(&target, &environment, &before) else {
            return Err((target, no_pass::PARTS.into()));
        };
        let Some(learned) = self.check_recipe_scope(&target, &mut keys) else {
            return Err((target, "the whole target has no key".into()));
        };
        self.returned_borrower(&target, before.key());
        self.note_start(&target, &before, snapshots);
        let drawn = self.drawn.contains(&target);
        let sample = !self.always_runs(&target) && self.checks.verifies(drawn);
        if let Err(why) = self.store.reuse_allowed(&target) {
            self.refuse_known(target, why, &keys.failed);
            return Ok(None);
        }
        let of = self
            .part(&target)
            .map(|part| format!(" of {part}"))
            .unwrap_or_default();
        let mut note = fresh(format!("{NO_MATCH}{of}"));
        let unwatched = before.inputs().whole().unwatched();
        for path in unwatched.iter().take(UNWATCHED) {
            match self.visible_ignored(path) {
                Some(name) => note.unwatched.push(name),
                None => note.protected_unwatched += 1,
            }
        }
        let build_reason = keys.build_reason();
        let builds = keys.answering();
        let whole = keys.whole;
        let mut looked = Looked {
            target,
            pending: Pending {
                choice: Choice {
                    scripts: None,
                    builds,
                    matched: false,
                    key: keys.own.alone,
                    grouped: keys.own.grouped,
                    failed: keys.failed,
                    sampled: None,
                },
                watch: boundary::Watch::Idle,
                observed: Vec::new(),
                kept_program_observed: Vec::new(),
                program_withheld: None,
                learned,
                unread: false,
                before,
                later: None,
                environment,
                launched,
            },
            note,
        };
        let answer = if self.audit {
            Err(Reply::Unknown("a read audit runs every target".into()))
        } else {
            self.graph_answer(
                &mut looked,
                whole.as_ref(),
                listing.stamps(),
                sample && drawn,
            )
        };
        let choice = &mut looked.pending.choice;
        choice.matched = answer.is_ok();
        let tried: Vec<_> = std::iter::once(&choice.key)
            .chain(&choice.grouped)
            .chain(whole.iter().flat_map(Builds::each))
            .collect();
        self.note_changes(&mut looked.note, &looked.target, &tried, !choice.matched);
        if !choice.matched && !looked.note.changed_search_path.is_empty() {
            super::miss::search_reason(&mut looked.note, &looked.pending.before);
        }
        let (pass, place) = match answer {
            Ok(hit) => hit,
            Err(reply) => {
                if self.refuses_part(&looked.target) {
                    self.refuse_known(
                        looked.target,
                        super::narrowed::NO_PART.into(),
                        &choice.failed,
                    );
                    return Ok(None);
                }
                say_unused(&mut looked.note, (&of, build_reason), reply);
                if !self.confirms
                    && let Some(why) = looked.pending.before.draft.take()
                {
                    looked.note.why = why;
                }
                self.wait(looked, None);
                return Ok(None);
            }
        };
        Ok(self.sort(looked, pass, place, sample))
    }

    fn sort(
        &mut self,
        mut looked: Looked,
        pass: VerdictPass,
        place: Place,
        sample: bool,
    ) -> Option<Matched> {
        if self.only_keeps(&looked.target) {
            looked.note.why = looked.pending.before.draft.take().unwrap_or_else(|| {
                if super::always::missing_reads(self.loaded, &looked.target) {
                    no_pass::KEPT_WITHOUT_READS.to_owned()
                } else {
                    no_pass::KEPT_FOR_A_GATE.to_owned()
                }
            });
            self.wait(looked, None);
            return None;
        }
        if !self.confirms
            && let Some(why) = looked.pending.before.draft.take()
        {
            looked.note.why = why;
            looked.note.origin = Some(pass.origin.clone());
            self.wait(looked, None);
            return None;
        }
        if sample {
            if place.checkable {
                self.verify(looked, pass);
            } else {
                looked.note.why =
                    "the check runs to verify a result covering more than this run can repeat"
                        .into();
                self.wait(looked, None);
            }
            None
        } else {
            Some(Matched {
                looked,
                pass,
                place,
            })
        }
    }

    /// Runs the target fresh although `pass` matches, to compare the two.
    fn verify(&mut self, mut looked: Looked, pass: VerdictPass) {
        looked.note.state = VerdictState::Sampled;
        looked.note.why = CHECKS.into();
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
            // The cause starts with the script and the line, and an edit above moves the line.
            let site = cause.split(' ').next().unwrap_or_default();
            let script = site.rsplit_once(':').map_or(site, |(script, _)| script);
            let code = &fastgate_diag::codes::select::COMPUTED_PROGRAM;
            self.warn_once(code, Some(script), cause);
        }
    }

    /// Warns of `cause` when nothing said the same before. `about` is what it names, the same in
    /// every run.
    pub(super) fn warn_once(
        &mut self,
        code: &'static fastgate_diag::Code,
        about: Option<&str>,
        cause: &str,
    ) {
        let mask = super::run_redactor(&self.loaded.config, None);
        let cause = mask.apply(cause);
        if self.wrong.iter().all(|said| said.cause != cause) {
            let warning = fastgate_diag::Diagnostic::warning(code, cause);
            self.wrong.push(match about {
                Some(about) => warning.about(mask.apply(about)),
                None => warning,
            });
        }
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

    /// Reuse a confirmed match. The checkout that
    /// reuses a pass of another one, or of an earlier state, records what that pass counts here.
    fn settle(
        &mut self,
        found: Matched,
        (artifacts, since): (&[InputStamp], (i64, i64)),
    ) -> Reused {
        let Matched {
            mut looked,
            pass,
            place:
                Place {
                    key,
                    whole,
                    by_graph,
                    ..
                },
        } = found;
        looked.note.built_with = by_graph.answer.verdict.built_with;
        looked.note.origin = Some(pass.origin.clone());
        let evidence = self.store.evidence(&self.loaded.root, artifacts);
        self.graph_matched(&looked.target, &looked.pending.choice);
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
        if !self.keeps_to_some(&target) {
            let ignored = pending.before.ignored();
            self.store
                .bind_ignored(&mut note, &key, ignored, &pass.origin);
            if !self.selecting {
                let place = (self.loaded.root.as_path(), target.as_str());
                let known = self.store.counted(place.0, place.1);
                let named = note.ignored_pass.as_ref();
                if !known
                    .as_ref()
                    .is_some_and(|record| record.speaks_for(named))
                {
                    let of = (place.1, &pending.before, &pending.choice.failed);
                    let files = (artifacts, BTreeSet::new());
                    let record = self.record(of, files, since, named.cloned(), known);
                    // Where nothing can be written, the pass still answers for this run, and the
                    // record of another pass speaks for none.
                    let _ = self.store.keep_counted(place, &record, || Some(()));
                }
            }
        }
        note.told.work = self.work(&target, &pending.choice.failed);
        note.told.evidence = Some(evidence);
        self.decisions.insert(target, (Some(key), note));
        let reused = ReusedPass {
            origin: pass.origin,
            passed: pass.counts.passed.get(),
            chosen,
        };
        (reused, pass.counts.skipped)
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

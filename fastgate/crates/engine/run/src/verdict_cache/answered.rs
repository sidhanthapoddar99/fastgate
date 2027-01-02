//! What a run settles from its stored passes before it asks the queue for anything.
//!
//! A pass settled here speaks for the moment of this look: its inputs were read twice then. They
//! are read once more only when other targets of the run ran, which may have written them. A
//! target that is not settled, also one drawn for a
//! verification sample, is decided again by the process that holds the run's grant.

use super::{Run, Snapshot, Waited, check::Checks, unix_now};
use crate::session::ReusedPass;
use fastgate_base::time::unix;
use fastgate_cache::Unkeyable;
use fastgate_cache::declared::RunInputs;
use fastgate_cache::ordinary::{Told, VerdictNote, Why, facts};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime};

/// A target or a part, and its environment.
pub type Asked = (String, BTreeMap<String, String>);

/// The settled targets of one run, and those that must run although a pass matches.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answered {
    /// Already rendered by the starter, never sent to a worker.
    #[serde(skip)]
    pub warnings: Vec<fastgate_diag::Diagnostic>,
    /// What the compiler said of itself for the key of each target that has one. Only the starter
    /// reads it.
    #[serde(skip)]
    pub compilers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub passes: BTreeMap<String, Answer>,
    /// The targets drawn for a verification sample: each runs fresh, however often it is decided.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub sampled: BTreeSet<String>,
    /// A confirming round needs ordinary slots even if its group note could not be saved.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub confirming: bool,
    /// What the look waited for in vain, so that no later look of the run waits for it again.
    #[serde(default, skip_serializing_if = "Waited::is_empty")]
    pub waited: Waited,
    /// Ignored files matched by a target's `reads` globs, relative to the project folder.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub glob_reads: BTreeMap<String, Vec<String>>,
    /// When the look began, as Unix `(secs, nanos)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<(i64, i64)>,
}

/// What a run knows of an answered target whose files changed before the run ended.
#[derive(Debug, Default)]
pub struct Moved {
    /// The first file or folder that changed, when it can be told.
    pub path: Option<String>,
    /// Who wrote it, when fastgate knows (such as `recipe \`name\`` or `` `target` ``).
    pub by: Option<String>,
    /// A change was found but neither its name nor its exclusion can be shown.
    pub protected: bool,
    /// Advice only for a visible ignored file whose rule the project has not settled.
    pub hint: Option<String>,
    /// Whether its passes are deleted, so the next run starts it.
    pub forgotten: bool,
}

/// One settled target: its pass, the cases its runner skipped, and the note that says why.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    /// The first look of a gate, for the worker that confirms its command passes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    pub pass: ReusedPass,
    pub skipped: usize,
    pub note: VerdictNote,
    /// What the note tells beside what it writes out.
    pub told: Told,
}

impl Answer {
    /// The note as the look that settled the target made it.
    pub fn noted(&self) -> VerdictNote {
        VerdictNote {
            told: self.told.clone(),
            ..self.note.clone()
        }
    }
}

/// How far a file's time can lie behind the clock: the system stamps a file with the time of its last
/// tick, which comes every 16 ms where it is slowest.
const TICK: Duration = Duration::from_millis(20);

impl Answered {
    pub fn is_empty(&self) -> bool {
        !self.confirming
            && self.passes.is_empty()
            && self.sampled.is_empty()
            && self.waited.is_empty()
    }

    /// Those of `targets` that no stored pass answered, in their order.
    pub fn left(&self, targets: &[String]) -> Vec<String> {
        let waits = |name: &&String| !self.passes.contains_key(*name);
        targets.iter().filter(waits).cloned().collect()
    }

    /// Keeps only as many passes as fit in `limit` bytes of JSON. Each other target waits again.
    pub fn keep_within(&mut self, limit: usize) {
        let mut used = 0;
        self.passes.retain(|name, answer| {
            let written = serde_json::to_vec(&(name, answer));
            used += written.map_or(limit, |json| json.len());
            used <= limit
        });
    }
}

impl Run<'_> {
    /// Decides each of `asked` before the run has a grant, and keeps the note of each one settled.
    pub fn answer(
        mut self,
        asked: &[Asked],
        inspected: impl FnOnce(&fastgate_cache::files::Files),
    ) -> Answered {
        let at = unix_now();
        self.draw_test_samples();
        let mut decided = self.decide_all(asked);
        if let Some(files) = self.files.as_deref() {
            inspected(files);
        }
        let mut warnings = std::mem::take(&mut self.wrong);
        warnings.extend(super::ctest_warning(self.loaded, decided.reused.keys()));
        let compilers = self.pending.iter().filter_map(|(name, pending)| {
            Some((name.clone(), pending.before.compiler()?.to_owned()))
        });
        let compilers = compilers.collect();
        let waited = self.answers.waited();
        let always = self.always;
        let mut notes = self.keep_reused();
        let passes = decided.reused.into_iter().filter_map(|(name, found)| {
            let (pass, skipped) = found;
            let note = notes.remove(&name)?;
            let snapshot = match always {
                super::Always::Answers => decided.snapshots.remove(&name),
                _ => None,
            };
            Some((
                name,
                Answer {
                    snapshot,
                    pass,
                    skipped,
                    told: note.told.clone(),
                    note,
                },
            ))
        });
        Answered {
            warnings,
            compilers,
            passes: passes.collect(),
            sampled: decided.sampled,
            confirming: false,
            waited,
            glob_reads: decided.glob_reads,
            at,
        }
    }

    /// Those of `asked` whose pass no longer matches, because their files changed since the time
    /// `since`, when the run was answered. Their passes are deleted, so the next run starts them:
    /// one that answered again and moved again would never let a run end.
    pub fn moved(
        mut self,
        asked: Vec<Asked>,
        since: Option<(i64, i64)>,
    ) -> BTreeMap<String, Moved> {
        self.checks = Checks::Drawn;
        self.confirms = true;
        let still = self.decide_all(&asked).reused;
        let names = asked.into_iter().map(|(name, _)| name);
        let gone: Vec<String> = names.filter(|name| !still.contains_key(name)).collect();
        let told = gone.into_iter().map(|name| {
            let inputs = self
                .pending
                .get(&name)
                .map(|pending| pending.before.inputs());
            let mut change = inputs
                .zip(since)
                .and_then(|(inputs, since)| {
                    self.change(inputs, since)
                        .or_else(|| self.change(inputs, before_tick(since)))
                })
                .unwrap_or_default();
            self.fill_from_decision(&name, &mut change);
            change.forgotten = self.take_back(&name, Why::Moved).is_ok();
            (name, change)
        });
        told.collect()
    }

    /// Remembers that each of `asked` failed, in a run that looked for no pass of it.
    ///
    /// The run has no key from before the target began, so the files count as they are now. Where
    /// one of them was written after `since`, when the target or its first recipe began, or nothing
    /// keys the target any more, as `unkeyed` says of some, nobody knows which pass the failure
    /// contradicts, so every pass of the target goes. Says whether no older pass can answer any more.
    pub fn failed(
        &mut self,
        asked: &[Asked],
        unkeyed: &BTreeSet<String>,
        since: Option<SystemTime>,
    ) -> bool {
        self.withdraw(asked, unkeyed, since, &BTreeSet::new())
    }

    /// A passing check with findings supersedes a quiet pass too, but says
    /// nothing about other inputs. Only a failure needs the fallback by name.
    pub fn withdraw(
        &mut self,
        asked: &[Asked],
        unkeyed: &BTreeSet<String>,
        since: Option<SystemTime>,
        findings: &BTreeSet<&str>,
    ) -> bool {
        let mut ended = true;
        for name in unkeyed {
            ended &= self.unknown_end(name, findings);
        }
        if asked.is_empty() {
            return ended;
        }
        let since = since.and_then(|since| unix(since.checked_sub(TICK)?));
        let known = self.withdraw_keyed(asked, since);
        if since.is_some() {
            let names = asked.iter().map(|(name, _)| name);
            for name in names.filter(|name| !known.contains(*name)) {
                ended &= self.unknown_end(name, findings);
            }
        }
        ended
    }

    fn unknown_end(&mut self, name: &str, findings: &BTreeSet<&str>) -> bool {
        if findings.contains(name) {
            self.tell_end(name, false);
            return true;
        }
        self.mark_red_unknown(name)
    }

    /// Withdraws the passes of each of `jobs` over the files as they are now, and gives those that
    /// began with the same files and whose older pass is ended.
    fn withdraw_keyed(&mut self, jobs: &[Asked], since: Option<(i64, i64)>) -> BTreeSet<String> {
        let Ok(listing) = self.moment(jobs, false) else {
            return BTreeSet::new();
        };
        let jobs = self.prepare_jobs(jobs);
        let taken = self.take(&jobs, &listing);
        let mut known = BTreeSet::new();
        for (job, before) in jobs.into_iter().zip(taken) {
            let Ok(before) = before else { continue };
            let Some(keys) = self.keys(&job.target, &job.effective, &before) else {
                continue;
            };
            let ended = self.invalidate(&job.target, &keys.failed);
            if ended
                && since
                    .is_none_or(|since| !self.written_during_failure(&job.target, &before, since))
            {
                known.insert(job.target);
            }
        }
        known
    }

    /// Whether any input of `before` was written at or after `since` by something other than a
    /// recipe behind `target` whose recorded output digest still matches on disk.
    fn written_during_failure(&self, target: &str, before: &Snapshot, since: (i64, i64)) -> bool {
        if !before.inputs().written_since(since) {
            return false;
        }
        let Some(blocks) = self.recipes.blocks.as_ref() else {
            return true;
        };
        let after = crate::recipes::Moment::default();
        let same = blocks.unchanged_made(target, &self.recipes.contents, &after);
        if same.is_empty() {
            return true;
        }
        before
            .inputs()
            .written_since_except(since, &self.loaded.root, |path| {
                fastgate_base::path::slashes(path).is_some_and(|own| same.contains(&own))
            })
    }

    /// Looks whole targets and parts up together.
    pub fn decide_leaves(&mut self, asked: &[Asked]) -> super::Decided {
        let mut decided = self.decide_all(asked);
        self.make_build_folders(asked, &mut decided);
        decided
    }

    /// Why the pass of `target`, whose files stood still while it ran, is not stored all the same:
    /// another target of the run wrote them before it began, and has moved them in an earlier run.
    /// The next run would begin with this pass, and lose it to that target again.
    pub(super) fn moves_each_run(&self, target: &str, before: &Snapshot) -> Option<Unkeyable> {
        let began = self.starting_snapshots.get(target)?;
        if began == before.key() || !self.store.files_move(target) {
            return None;
        }
        let change = self
            .run_started
            .and_then(|since| self.change(before.inputs(), since))
            .unwrap_or_default();
        let what = match change.path {
            Some(path) => format!("`{path}`"),
            None if change.protected => "1 protected file".to_owned(),
            None => "a file".to_owned(),
        };
        let hint = change
            .hint
            .map(|text| format!(". {text}"))
            .unwrap_or_default();
        Some(Unkeyable::new(format!(
            "{what} changed after the run began and before the target did, as in an earlier run, \
             so its pass is not stored{hint}"
        )))
    }

    /// A file that changed since `since`, with advice when Git ignores it.
    fn change(&self, inputs: &RunInputs, since: (i64, i64)) -> Option<Moved> {
        let (path, hint) = if let Some(path) = inputs.changed_since(since, 1).first() {
            (self.visible_input(path), None)
        } else {
            let path = inputs.whole().ignored_since(since, |_| true)?;
            let shown = self.visible_ignored(&path);
            let hint = shown
                .as_ref()
                .and_then(|_| self.place.exclude.hint(&path))
                .filter(|hint| !self.redactor().protects(hint));
            (shown, hint)
        };
        Some(Moved {
            protected: path.is_none(),
            path,
            by: None,
            hint,
            forgotten: false,
        })
    }

    /// Shows a changed input path while still hiding forbidden files and secret values. Unlike
    /// [`Self::visible_ignored`], non-secret paths outside the checkout root are not falsely
    /// marked protected just because they start with `/`.
    fn visible_input(&self, path: &std::path::Path) -> Option<String> {
        if let Ok(own) = path.strip_prefix(&self.loaded.root) {
            return self.visible_ignored(own);
        }
        if !path.is_absolute() {
            return self.visible_ignored(path);
        }
        visible_external(path, |text| self.redactor().protects(text))
    }

    /// Fills any missing file or recipe writer from the decision note recorded during `moved`.
    fn fill_from_decision(&self, name: &str, change: &mut Moved) {
        let Some((_, note)) = self.decisions.get(name) else {
            return;
        };
        if change.path.is_none()
            && !change.protected
            && let Some(ignored) = &note.changed_ignored
        {
            if let Some(entry) = ignored.paths.first() {
                change.path = Some(entry.path.clone());
            } else if ignored.protected > 0 {
                change.protected = true;
            }
        }
        if change.by.is_none()
            && let Some(recipe) = note
                .changed
                .iter()
                .find_map(|part| facts::recipe_name(part))
        {
            change.by = Some(format!("recipe `{recipe}`"));
        }
    }

    /// Runs each of `targets` fresh when a pass matches it, because an earlier decision of this run
    /// drew it for a verification sample. This one draws none, so a run draws once.
    pub fn sample(&mut self, targets: &BTreeSet<String>) {
        self.drawn.clone_from(targets);
        self.checks = Checks::Drawn;
    }

    /// Goes on from `answered`, the look that this run took before it asked the queue.
    pub fn goes_on_from(&mut self, answered: &Answered) {
        self.sample(&answered.sampled);
        self.waited_before(&answered.waited);
    }

    /// Asks nothing that an earlier look of this run waited for in vain, unless a command ran since.
    pub fn waited_before(&mut self, waited: &Waited) {
        self.answers.waited_before(waited);
    }

    /// What the run waited for in vain so far, for the processes that come after this one.
    pub fn waited(&self) -> Waited {
        self.answers.waited()
    }
}

/// Subtracts one filesystem tick from a `(secs, nanos)` timestamp.
fn before_tick((secs, nanos): (i64, i64)) -> (i64, i64) {
    let tick = i64::from(TICK.subsec_nanos());
    if nanos >= tick {
        (secs, nanos - tick)
    } else {
        (secs.saturating_sub(1), nanos + 1_000_000_000 - tick)
    }
}

/// Shows an external absolute input path unless it is forbidden (e.g. `.env`) or holds a secret.
fn visible_external(path: &std::path::Path, protects: impl Fn(&str) -> bool) -> Option<String> {
    if fastgate_base::forbidden(path) {
        return None;
    }
    let text = fastgate_base::path::slashes(path)?;
    (!protects(&text)).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_cache::ordinary::VerdictState;

    fn answered(names: &[String]) -> Answered {
        let answer = Answer {
            snapshot: None,
            pass: ReusedPass {
                origin: "run-1".into(),
                passed: 3,
                chosen: None,
            },
            skipped: 1,
            note: VerdictNote {
                built_with: vec!["other.unit".into()],
                state: VerdictState::Reused,
                why: "it matches".into(),
                changed: Vec::new(),
                changed_ignored: None,
                ignored_pass: None,
                last_why: String::new(),
                changed_environment: Default::default(),
                changed_search_path: Default::default(),
                details: Default::default(),
                previous: None,
                compared_with: None,
                origin: Some("run-1".into()),
                unwatched: Vec::new(),
                protected_unwatched: 0,
                rerun_cause: None,
                programs: Vec::new(),
                told: Told::default(),
            },
            told: Told {
                work: Some(7),
                evidence: Some(9),
                ..Told::default()
            },
        };
        Answered {
            warnings: Vec::new(),
            compilers: BTreeMap::new(),
            passes: names.iter().map(|n| (n.clone(), answer.clone())).collect(),
            sampled: BTreeSet::new(),
            confirming: false,
            waited: Waited::default(),
            glob_reads: BTreeMap::new(),
            at: None,
        }
    }

    #[test]
    fn passes_that_do_not_fit_leave_their_targets_to_the_worker() {
        let names: Vec<String> = ["a", "b", "c"].map(str::to_owned).into();
        let whole = answered(&names);
        assert_eq!(whole.left(&names), [""; 0]);
        let written = serde_json::to_string(&whole).unwrap();
        let mut read: Answered = serde_json::from_str(&written).unwrap();
        read.keep_within(written.len());
        assert_eq!(read.passes["b"].pass.passed, 3);
        assert_eq!(read.passes["b"].noted().built_with, ["other.unit"]);
        assert_eq!(read.passes["b"].noted().told, whole.passes["b"].told);
        assert_eq!(read.left(&names), [""; 0]);
        read.keep_within(written.len() * 2 / 3);
        assert_eq!(read.left(&names), ["c"]);
        read.keep_within(0);
        assert_eq!(read.left(&names), names);
    }

    /// A look that found no pass still tells the worker what it need not wait for.
    #[test]
    fn a_wait_in_vain_alone_is_sent_to_the_worker() {
        let told = Answered {
            waited: serde_json::from_str(r#"{"one":{"ms":60000,"said":"","again":false}}"#)
                .unwrap(),
            ..Answered::default()
        };
        assert!(Answered::default().is_empty() && !told.is_empty());
    }

    #[test]
    fn external_input_paths_are_shown_unless_forbidden_or_secret() {
        use std::path::Path;
        assert_eq!(
            visible_external(Path::new("/tmp/tool/config.toml"), |_| false).as_deref(),
            Some("/tmp/tool/config.toml")
        );
        assert_eq!(
            visible_external(Path::new("/tmp/app/.env.local"), |_| false),
            None
        );
        assert_eq!(
            visible_external(Path::new("/tmp/tool/tok"), |s| s.contains("tok")),
            None
        );
    }
}

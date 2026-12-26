//! A file a test opened is an input of its target from then on. The record of the pass names it,
//! and the next fresh run looks at it before and after, as at an input: a file that changed in
//! between stores no pass, and one that stayed joins the new pass. A run that cannot read the
//! record learns such a file again from its own watch.

use super::Withheld;
use super::observed::{stamp_unchanged, with_more};
use crate::contract::ToolReplay;
use crate::session::TargetReport;
use crate::verdict::TargetStatus;
use crate::verdict_cache::{Pending, Run, snapshot::Snapshot};
use fastgate_base::fs::inspect::Identity;
use fastgate_cache::files::ignored::{Counted, Recheck};
use fastgate_cache::input::{InputKind, InputStamp, WatchedEntry};
use fastgate_cache::ordinary::counted::Record;
use fastgate_cache::ordinary::ignored::Baseline;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// What one fresh run of a target knows of the files its passes learned.
#[derive(Default)]
pub(in crate::verdict_cache) struct Recorded {
    /// The target's record when the run was decided. `None` when there was none.
    pub(in crate::verdict_cache) record: Option<Record>,
    /// Each file the record says a test opened, as the last look before the target found it.
    before: Vec<Known>,
    /// The files a test opened that the new pass checks.
    pub(in crate::verdict_cache) opened: BTreeSet<String>,
}

/// A learned file at one look.
struct Known {
    path: String,
    revision: Option<Identity>,
    /// When that look began.
    looked: (i64, i64),
}

impl Known {
    fn at(top: &Path, path: String, looked: (i64, i64)) -> Self {
        let revision = revision(top, &path);
        Self {
            path,
            revision,
            looked,
        }
    }
}

impl Recorded {
    /// Whether `path`, below `top`, is a file the record names, so the watch leaves it alone.
    pub(super) fn holds(&self, top: &Path, path: &Path) -> bool {
        let own = path
            .strip_prefix(top)
            .ok()
            .and_then(fastgate_base::path::slashes);
        own.is_some_and(|own| self.before.iter().any(|known| known.path == own))
    }

    /// Adds the files the watch stamped in this run, relative to the checkout's top.
    pub(super) fn learn(&mut self, stamped: &[PathBuf]) {
        let paths = stamped.iter();
        self.opened
            .extend(paths.filter_map(|path| fastgate_base::path::slashes(path)));
    }
}

impl Run<'_> {
    /// Looks at the files the last pass of `target` learned, before its fresh run starts.
    pub(in crate::verdict_cache) fn look_learned(&mut self, target: &str, pending: &mut Pending) {
        let record = pending
            .learned
            .record
            .take()
            .or_else(|| self.store.counted(&self.loaded.root, target));
        // The clock a change time is told by, so a later change never shows a time before the look.
        let looked = fastgate_base::fs::file::stamped_now();
        let top = &self.place.repo.top;
        let before = record.iter().flat_map(|record| &record.opened);
        pending.learned = Recorded {
            before: before
                .map(|path| Known::at(top, path.clone(), looked))
                .collect(),
            record,
            opened: BTreeSet::new(),
        };
    }

    /// Only a completed snapshot can vouch for the commands a target starts.
    pub(in crate::verdict_cache) fn inspected_replay(&self, target: &str) -> Option<ToolReplay> {
        let record = self.pending.get(target)?.learned.record.as_ref();
        let same = record.is_none_or(|record| {
            let counted = record.counted.as_ref();
            counted.is_some_and(|counted| counted.moved(&self.recheck(false)).0.is_none())
        });
        if !same {
            return Some(ToolReplay::Forget);
        }
        // A change against Git can stay the same for many runs. Without another file edit,
        // finish the work that a run over the change alone can leave out. The comparison
        // only asks for more work. It never vouches for a pass.
        let (_, note) = self.decisions.get(target)?;
        Some(if note.changed.iter().any(|part| part == "files") {
            ToolReplay::Allow
        } else {
            ToolReplay::Complete
        })
    }

    fn recheck(&self, reads: bool) -> Recheck {
        let rules = &self.loaded.project.fastignore;
        Recheck::new(&self.place.repo.top, rules, reads)
    }

    /// Looks again at the learned files of a target that passed, after its run. One that is not as
    /// it was before stores no pass; one that is joins the new pass by its content.
    pub(super) fn recheck_learned(
        &mut self,
        target: &TargetReport,
        pending: &mut Pending,
    ) -> Option<Withheld> {
        if target.status != TargetStatus::Passed && !self.has_program_rows(&target.name) {
            pending.unread |= !pending.learned.before.is_empty();
            return None;
        }
        let top = self.place.repo.top.clone();
        let whole = pending.before.inputs().whole();
        let mut changed = Vec::new();
        for known in &pending.learned.before {
            let (path, was) = (&known.path, &known.revision);
            if whole.target_writes(&top.join(path)) {
                continue;
            }
            let now = revision(&top, path);
            // A missing file has only a historical name. Keep the refusal without
            // using that name in the warning, its remedy or the stored reason.
            if now.is_none() && was.is_some() {
                self.tell_what_it_writes(
                    &target.name,
                    fastgate_cache::declared::IgnoredChange::Removed,
                    &BTreeSet::new(),
                );
                return Some(Withheld::new(
                    "1 previously read ignored file disappeared during the command, so no pass is stored",
                ));
            }
            let late = now.as_ref().and_then(Identity::changed);
            if now != *was || late.is_some_and(|late| late >= known.looked) {
                changed.push(PathBuf::from(path));
                continue;
            }
            let full = top.join(path);
            let Some(now) = now.filter(|_| !whole.answers_for(&full)) else {
                continue;
            };
            let Ok(stamp) = stamp_unchanged(&full, &now) else {
                changed.push(PathBuf::from(path));
                continue;
            };
            pending.observed.push(stamp);
            pending.learned.opened.insert(path.clone());
        }
        let first = self.redactor().ignored_description(changed.first()?);
        let why = format!(
            "{}, which an earlier pass read, changed during the command, so no pass is stored",
            with_more(first, changed.len())
        );
        Some(Withheld { why, changed })
    }

    /// The record of `pass`, one of `target` that counts what the look `at` found and that checks
    /// the `artifacts` beside its key. Its tests opened the files `opened`, and what an earlier
    /// pass learned stays, as far as this one counts it.
    pub(in crate::verdict_cache) fn record(
        &self,
        (target, at, key): (&str, &Snapshot, &fastgate_cache::ordinary::VerdictKey),
        (artifacts, mut opened): (&[InputStamp], BTreeSet<String>),
        since: (i64, i64),
        pass: Option<Baseline>,
        mut known: Option<Record>,
    ) -> Record {
        let scoped = self.scoped.contains_key(target);
        // Nor does this checkout know the rest where only parts passed. Another one can have built it.
        let whole = known.as_ref().and_then(|known| known.counted.as_ref());
        let rest = self.store.compiled().of(target);
        let rest = rest.filter(|path| scoped && !whole.is_some_and(|whole| whole.holds(path)));
        let mut counted = self.counts(at, artifacts, rest, since);
        if let Some(known) = &mut known {
            opened.append(&mut known.opened);
            // A pass of one part says nothing of what the rest of the target counts.
            if scoped {
                let both = counted.zip(known.counted.take());
                counted = both.and_then(|(own, whole)| own.beside(whole));
            }
        }
        if let Some(counted) = &counted {
            opened.retain(|path| counted.holds(path));
        }
        let record = Record::new(pass, counted, opened);
        if !key.facts.is_empty()
            && matches!(
                self.loaded.config.runs[target].kind,
                fastgate_workspace::config::RunKind::Rust(_)
            )
        {
            return record.with_recipes(key, scoped, known.as_ref());
        }
        record
    }

    /// What a pass counts that Git does not list: all that its key counts at the look `at`, each of
    /// its `artifacts`, and `rest`, by path from the checkout's top. `None` when a file with a stamp
    /// of its own changed at or after `since`, or could not be read.
    fn counts(
        &self,
        at: &Snapshot,
        artifacts: &[InputStamp],
        rest: impl Iterator<Item = String>,
        since: (i64, i64),
    ) -> Option<Counted> {
        let look = self.recheck(true);
        let whole = at.inputs().whole();
        let mut counted = whole.unlisted(at.ignored());
        let stamps = at.inputs().stamps().iter().chain(artifacts);
        let stamps = stamps.map(|stamp| (stamp.key().0.to_owned(), stamp.key().1));
        let rest = rest.map(|path| self.place.repo.top.join(path));
        let rest = rest.map(|path| match path.is_dir() {
            true => (path, InputKind::CompiledDir),
            false => (path, InputKind::CompiledBytes),
        });
        for path in self.stamped(stamps.chain(rest))? {
            let own = Path::new(&path);
            let known = at.files.lists(own) || whole.answers_for(&at.files.root().join(own));
            if !known && !counted.add(&look, path, since) {
                return None;
            }
        }
        counted.trace(&look, since)
    }

    /// The files in the checkout that have a stamp of these, by path from its top, those of a
    /// watched folder one by one.
    fn stamped(
        &self,
        stamps: impl Iterator<Item = (PathBuf, InputKind)>,
    ) -> Option<BTreeSet<String>> {
        let canonical = |path: &Path| fastgate_base::path::canonical(path).ok();
        let (root, top) = (&self.loaded.root, &self.place.repo.top);
        let (real_root, real_top) = (canonical(root)?, canonical(top)?);
        let mut paths = BTreeSet::new();
        for (path, kind) in stamps {
            let full = real_root.join(path);
            let own = full.strip_prefix(&real_top).or(full.strip_prefix(top));
            let Ok(own) = own else { continue };
            if kind == InputKind::CompiledDir {
                let (_, held) = InputStamp::compiled_dir(&real_root, full.clone()).ok()?;
                let files = held.iter().filter(|(_, held)| **held != WatchedEntry::Dir);
                paths.extend(files.map(|(name, _)| own.join(name)));
            } else {
                paths.insert(own.to_owned());
            }
        }
        let names = paths.iter().map(|path| fastgate_base::path::slashes(path));
        names.collect()
    }
}

/// The revision of the regular file at `path` below `top`, or `None` when it is gone or is no
/// regular file.
fn revision(top: &Path, path: &str) -> Option<Identity> {
    fastgate_base::fs::inspect::identity(top, Path::new(path))
        .ok()
        .flatten()
}

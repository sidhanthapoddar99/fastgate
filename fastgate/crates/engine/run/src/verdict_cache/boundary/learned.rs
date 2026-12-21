//! A file a test opened is an input of its target from then on. The pass that learned it keeps a
//! record of it in the checkout's store, and the next fresh run looks at it before and after,
//! as at an input: a file that changed in between stores no pass, and one that stayed joins the new
//! pass. A missing or stale record costs nothing but this protection.

use super::observed::{BOUND, stamp_unchanged};
use crate::contract::ToolReplay;
use crate::session::TargetReport;
use crate::verdict::TargetStatus;
use crate::verdict_cache::{Pending, Run, snapshot::Snapshot};
use fastgate_base::fs::inspect::Identity;
use fastgate_cache::ordinary::learned::{Learned, revision};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What one fresh run of a target knows of the files its passes learned.
#[derive(Default)]
pub(in crate::verdict_cache) struct Recorded {
    /// The target's record when the run was decided.
    record: Option<Learned>,
    /// Each file the record says a test opened, with its revision at the look before the run.
    before: Vec<(String, Option<Identity>)>,
    /// When that look began.
    looked: (i64, i64),
    /// The files a test opened that the new pass counts, with the revisions their stamps hold.
    opened: BTreeMap<String, Identity>,
}

impl Recorded {
    /// Whether `path`, below `top`, is a file the record names, so the watch leaves it alone.
    pub(super) fn holds(&self, top: &Path, path: &Path) -> bool {
        let own = path
            .strip_prefix(top)
            .ok()
            .and_then(fastgate_base::path::slashes);
        own.is_some_and(|own| self.before.iter().any(|(known, _)| *known == own))
    }

    /// Adds the files the watch stamped in this run, relative to the checkout's top.
    pub(super) fn learn(&mut self, stamped: Vec<(PathBuf, Identity)>) {
        for (path, was) in stamped {
            if let Some(path) = fastgate_base::path::slashes(&path) {
                self.opened.insert(path, was);
            }
        }
    }
}

impl Run<'_> {
    /// Looks at the files the last pass of `target` learned, before its fresh run starts. The
    /// checkout's records are read once per run.
    pub(in crate::verdict_cache) fn look_learned(&mut self, target: &str, pending: &mut Pending) {
        let records = (self.records).get_or_insert_with(|| self.store.learned(&self.loaded.root));
        let Some(record) = records.get(target).cloned() else {
            return;
        };
        // The clock a change time is told by, so a later change never shows a time before the look.
        let looked = fastgate_base::fs::file::stamped_now();
        let top = &self.place.repo.top;
        let before = record
            .opened
            .keys()
            .map(|path| (path.clone(), revision(top, path)));
        pending.learned = Recorded {
            before: before.collect(),
            record: Some(record),
            looked,
            opened: BTreeMap::new(),
        };
    }

    /// Only a completed snapshot can vouch for the commands a target starts.
    pub(in crate::verdict_cache) fn inspected_replay(&self, target: &str) -> Option<ToolReplay> {
        let record = self.pending.get(target)?.learned.record.as_ref();
        Some(
            if record.is_some_and(|record| record.moved(&self.place.repo.top).next().is_some()) {
                ToolReplay::Forget
            } else {
                ToolReplay::Allow
            },
        )
    }

    /// Looks again at the learned files of a target that passed, after its run. One that is not as
    /// it was before stores no pass; one that is joins the new pass by its content.
    pub(in crate::verdict_cache) fn recheck_learned(
        &mut self,
        target: &TargetReport,
        pending: &mut Pending,
    ) -> Option<String> {
        if target.status != TargetStatus::Passed {
            return None;
        }
        let top = self.place.repo.top.clone();
        let whole = pending.before.inputs().whole();
        for (path, was) in &pending.learned.before {
            let now = revision(&top, path);
            // A missing file has only a historical name. Keep the refusal without
            // using that name in the warning, its remedy or the stored reason.
            if now.is_none() && was.is_some() {
                self.tell_what_it_writes(
                    &target.name,
                    fastgate_cache::declared::IgnoredChange::Removed,
                );
                return Some("1 previously read ignored file disappeared during the command, so no pass is stored".into());
            }
            let late = now.as_ref().and_then(Identity::changed);
            let changed = |run: &mut Self| {
                let mut why = format!(
                    "{}, which an earlier pass read, changed during the command, so no pass is stored",
                    run.redactor().ignored_description(Path::new(path))
                );
                run.warn_changed(&target.name, Path::new(path), &mut why);
                Some(why)
            };
            if now != *was || late.is_some_and(|late| late >= pending.learned.looked) {
                return changed(self);
            }
            let full = top.join(path);
            let Some(now) = now.filter(|_| !whole.is_some_and(|w| w.answers_for(&full))) else {
                continue;
            };
            let Ok(stamp) = stamp_unchanged(&full, &now) else {
                return changed(self);
            };
            pending.observed.push(stamp);
            pending.learned.opened.insert(path.clone(), now);
        }
        None
    }

    /// After `target`'s pass is reused, keeps the revision now of each recorded file that moved
    /// with the same content, such as one another checkout's install linked, so the next plan does
    /// not pick the target for it again. Only a record with a moved file is written.
    pub(in crate::verdict_cache) fn refresh_learned(&mut self, target: &str) {
        let records = (self.records).get_or_insert_with(|| self.store.learned(&self.loaded.root));
        let top = &self.place.repo.top;
        let Some(fresh) = records.get(target).and_then(|record| record.refreshed(top)) else {
            return;
        };
        self.store.keep_learned(&self.loaded.root, target, fresh);
    }

    /// Replaces the record of `target` with what its new pass counts that Git never lists.
    pub(in crate::verdict_cache) fn keep_learned(
        &self,
        target: &str,
        learned: Recorded,
        after: &Snapshot,
    ) {
        let had = learned.record.unwrap_or_default();
        let top = &self.place.repo.top;
        let record = self
            .record_of(learned.opened, after)
            .with_contents(top, &had);
        // The store is written only when the record changes.
        if record != had {
            self.store.keep_learned(&self.loaded.root, target, record);
        }
    }

    /// The record of a pass: the files a test opened, and the ignored files the config names with
    /// their revisions now, up to the bound of files a pass takes from the watch; the folders
    /// behind a link whose listed files the pass counts; and whether it counts every listed file in
    /// its reach. All paths are relative to the checkout's top, with forward slashes.
    fn record_of(&self, opened: BTreeMap<String, Identity>, after: &Snapshot) -> Learned {
        let top = &self.place.repo.top;
        let whole = after.inputs().whole();
        let named = whole.map_or(&[][..], |whole| whole.named_ignored());
        let room = BOUND.files.saturating_sub(opened.len());
        let named = named.iter().take(room);
        let named = named.filter_map(|path| Some((path.clone(), revision(top, path)?)));
        let mut opened = opened;
        while opened.len() > BOUND.files {
            opened.pop_last();
        }
        let behind = whole.map_or(&[][..], |whole| whole.linked_folders());
        Learned {
            opened,
            named: named.collect(),
            destinations: behind
                .iter()
                .filter_map(|folder| fastgate_base::path::slashes(folder))
                .collect(),
            reach: whole.is_some_and(|whole| whole.counts_whole_reach()),
            contents: BTreeMap::new(),
        }
    }
}

//! The files a formatter skipped in its last run of a unit, kept in the home for the next run.
//!
//! It is only a hint for which questions to ask: the next run asks the tool about the files it
//! checked before in one call and about those it skipped in another, and the tool's own counts
//! still decide every file. A stale, torn or foreign hint costs starts, never a wrong pass, so it
//! needs no lock and no stamp. Every checkout of the project shares a unit's hint, and its folder
//! exists only while it holds a file.

use super::{Ctx, build_dir, located, unit_folder};
use fastgate_base::fs::{atomic, regular};
use fastgate_workspace::check::Unit;
use std::collections::BTreeSet;
use std::path::Path;

/// A hint larger than this is left unread and unwritten.
const MAX: usize = 8 << 20;
const FILE: &str = "skipped";

/// One unit's hint in the home, or none for a run without a project.
pub(super) struct Hint<'a> {
    ctx: &'a Ctx<'a>,
    folder: Option<String>,
}

impl<'a> Hint<'a> {
    pub(super) fn of(unit: &Unit, ctx: &'a Ctx<'a>) -> Self {
        let what = format!("{}-skipped", unit.tool.name());
        let folder = ctx
            .control
            .project
            .map(|_| unit_folder(unit, &what, Path::new(&unit.root)));
        Self { ctx, folder }
    }

    /// The files the tool skipped last time; empty when there is no readable hint.
    pub(super) fn read(&self) -> BTreeSet<String> {
        let Some(dir) = self.folder.as_ref().and_then(|f| located(self.ctx, f).ok()) else {
            return BTreeSet::new();
        };
        let bytes = regular::read(&dir.join(FILE), MAX).ok().flatten();
        let text = bytes.and_then(|bytes| String::from_utf8(bytes).ok());
        text.map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    /// Keeps `skipped` as the files skipped among `supplied`, and the old hint's files that this run
    /// did not supply but the project still has. An empty hint leaves the home; nothing is written
    /// when nothing changed, and a failed write is no fault.
    pub(super) fn keep(
        &self,
        old: &BTreeSet<String>,
        project: &[String],
        supplied: &[String],
        skipped: &BTreeSet<String>,
    ) {
        let Some(folder) = &self.folder else { return };
        let project: BTreeSet<_> = project.iter().collect();
        let supplied: BTreeSet<_> = supplied.iter().collect();
        let kept = old
            .iter()
            .filter(|f| project.contains(f) && !supplied.contains(f));
        let mut new: BTreeSet<_> = kept.collect();
        new.extend(skipped);
        if new.len() == old.len() && new.iter().all(|f| old.contains(*f)) {
            return;
        }
        if new.is_empty() {
            if let Ok(dir) = located(self.ctx, folder) {
                let _ = std::fs::remove_file(dir.join(FILE));
                let _ = std::fs::remove_dir(dir);
            }
            return;
        }
        let text: String = new.iter().map(|f| format!("{f}\n")).collect();
        if text.len() <= MAX
            && let Ok(dir) = build_dir(self.ctx, folder)
        {
            let _ = atomic::write_unflushed(&dir.join(FILE), text.as_bytes());
        }
    }
}

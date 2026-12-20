//! The files a formatter skipped in its last run of a unit, kept in the home for the next run.
//!
//! It is only a hint for which questions to ask: the next run asks the tool about the files it
//! checked before in one call and about those it skipped in another, and the tool's own counts
//! still decide every file. A stale, torn or foreign hint costs starts, never a wrong pass, so it
//! needs no lock and no stamp.

use super::{Ctx, unique, unit_dir};
use fastgate_base::fs::regular;
use fastgate_workspace::check::Unit;
use std::collections::BTreeSet;
use std::path::PathBuf;

/// A hint larger than this is left unread and unwritten.
const MAX: usize = 8 << 20;
const FILE: &str = "skipped";

/// One unit's hint in the home, or none for a run without a home or project.
pub(super) struct Hint(Option<PathBuf>);

impl Hint {
    pub(super) fn of(unit: &Unit, ctx: &Ctx<'_>) -> Self {
        Self(unit_dir(
            unit,
            ctx,
            &format!("{}-skipped", unit.tool.name()),
        ))
    }

    /// The files the tool skipped last time; empty when there is no readable hint.
    pub(super) fn read(&self) -> BTreeSet<String> {
        let Some(dir) = &self.0 else {
            return BTreeSet::new();
        };
        let bytes = regular::read(&dir.join(FILE), MAX).ok().flatten();
        let text = bytes.and_then(|bytes| String::from_utf8(bytes).ok());
        text.map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    /// Keeps `skipped` as the files skipped among `supplied`, and the old hint for files this run
    /// did not supply. Nothing is written when nothing changed, and a failed write is no fault.
    pub(super) fn keep(&self, old: &BTreeSet<String>, supplied: &[String], skipped: &[String]) {
        let Some(dir) = &self.0 else { return };
        let supplied: BTreeSet<_> = supplied.iter().collect();
        let mut new: BTreeSet<_> = old.iter().filter(|f| !supplied.contains(f)).collect();
        new.extend(skipped);
        if new.len() == old.len() && new.iter().all(|f| old.contains(*f)) {
            return;
        }
        let text: String = new.iter().map(|f| format!("{f}\n")).collect();
        if text.len() > MAX {
            return;
        }
        let temp = dir.join(format!("{FILE}.{}", unique()));
        if std::fs::write(&temp, text).is_err() || std::fs::rename(&temp, dir.join(FILE)).is_err() {
            let _ = std::fs::remove_file(&temp);
        }
    }
}

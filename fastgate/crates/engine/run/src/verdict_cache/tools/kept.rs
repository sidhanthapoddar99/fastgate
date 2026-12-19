//! Answers that one phase of a run keeps for the next. A run asks its tools again once its commands
//! ran, because a command can change a tool. An answer that rests only on the checkout's files and
//! on the answers of a few cheap questions, such as Go's list of packages on Go's release and its
//! settings, is kept all the same while both still hold: the look at the checkout that it was made
//! under is the look of the later snapshot, which a later look shares only when no file came, went
//! or changed since, and each question that settles it answers the same now. Anything unsure asks
//! the tool again.

use super::{AnswerCell, Asked};
use fastgate_cache::files::{Files, Kind};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

/// The look at the checkout that the snapshots of one phase took.
#[derive(Default)]
pub(super) enum Moment {
    #[default]
    Unseen,
    One(Arc<Files>),
    /// The snapshots of the phase took different looks, so no answer is known to rest on one.
    Mixed,
}

impl Moment {
    pub(super) fn see(&mut self, files: &Arc<Files>) {
        *self = match std::mem::take(self) {
            Self::Unseen => Self::One(Arc::clone(files)),
            Self::One(seen) if Arc::ptr_eq(&seen, files) => Self::One(seen),
            Self::One(_) | Self::Mixed => Self::Mixed,
        };
    }
}

/// The answers of the phase before, and the one look at the checkout they were made under.
pub(super) struct Earlier {
    files: Arc<Files>,
    answers: BTreeMap<Asked, String>,
}

impl Earlier {
    /// What a phase that took `moment` answered in `cells`. Nothing when its snapshots took more
    /// than one look, or none.
    pub(super) fn of(moment: Moment, cells: BTreeMap<Asked, AnswerCell>) -> Option<Self> {
        let Moment::One(files) = moment else {
            return None;
        };
        let answered = |cell: AnswerCell| match Arc::try_unwrap(cell) {
            Ok(cell) => cell.into_inner(),
            Err(cell) => cell.get().cloned(),
        };
        let answers = cells.into_iter().filter_map(|(asked, cell)| {
            let entry = answered(cell)?;
            if entry.from_shared {
                return None;
            }
            Some((asked, entry.value.ok()?))
        });
        Some(Self {
            files,
            answers: answers.collect(),
        })
    }

    /// The earlier answer to `asked`, when the snapshot asking took the look `files`, the one it
    /// was made under.
    pub(super) fn answer(&self, asked: &Asked, files: &Arc<Files>) -> Option<&str> {
        let same = Arc::ptr_eq(&self.files, files);
        same.then(|| self.answers.get(asked).map(String::as_str))
            .flatten()
    }
}

/// Whether the look `files` holds the file at `path`: it lies in the checkout, and the look lists it,
/// so it would have seen the file change. Git ignores no such file.
pub(super) fn holds(files: &Files, path: &Path) -> bool {
    let Ok(real) = fastgate_base::path::canonical(path) else {
        return false;
    };
    let Ok(inside) = real.strip_prefix(files.root()) else {
        return false;
    };
    let state = files.file(inside);
    state.is_some_and(|state| state.kind != Kind::Absent)
}

#[cfg(test)]
#[path = "kept/tests.rs"]
mod tests;

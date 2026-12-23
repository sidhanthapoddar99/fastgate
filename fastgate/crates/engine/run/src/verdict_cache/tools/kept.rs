//! Answers that one phase of a run keeps for the next. A run asks its tools again once its commands
//! ran, because a command can change a tool. An answer that rests only on the checkout's files and
//! on the answers of a few cheap questions, such as Go's list of packages on Go's release and its
//! settings, is kept all the same while both still hold: the look at the checkout that it was made
//! under is the look of the later snapshot, which a later look shares only when no file came, went
//! or changed since, and each question that settles it answers the same now. Anything unsure asks
//! the tool again.

mod held;

pub(super) use held::{LeftOut, holds, holds_answer};

use super::shared::{self, SharedEntry, SharedMetadata};
use super::{AnswerCell, Asked};
use crate::language::ToolQuery;
use fastgate_cache::files::{Files, ignored::Entries};
use fastgate_store::CaseKeys;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The look at the checkout that the snapshots of one phase took, with the Git-ignored inventory
/// captured when any settled question ran in that phase.
#[derive(Default, Clone)]
pub(super) enum Moment {
    #[default]
    Unseen,
    One {
        files: Arc<Files>,
        ignored: Option<Arc<Entries>>,
    },
    /// The snapshots of the phase took different looks, so no answer is known to rest on one.
    Mixed,
}

impl Moment {
    pub(super) fn see(&mut self, files: &Arc<Files>) {
        *self = match std::mem::take(self) {
            Self::Unseen => Self::One {
                files: Arc::clone(files),
                ignored: None,
            },
            Self::One {
                files: seen,
                ignored,
            } if Arc::ptr_eq(&seen, files) => Self::One {
                files: seen,
                ignored,
            },
            Self::One { .. } | Self::Mixed => Self::Mixed,
        };
    }

    pub(super) fn needs_ignored(&self, files: &Arc<Files>) -> bool {
        matches!(
            self,
            Self::One {
                files: seen,
                ignored: None,
            } if Arc::ptr_eq(seen, files)
        )
    }

    pub(super) fn record_ignored(&mut self, files: &Arc<Files>, entries: Arc<Entries>) {
        if let Self::One {
            files: seen,
            ignored,
        } = self
            && Arc::ptr_eq(seen, files)
            && ignored.is_none()
        {
            *ignored = Some(entries);
        }
    }
    pub(super) fn files(&self) -> Option<&Arc<Files>> {
        match self {
            Self::One { files, .. } => Some(files),
            Self::Unseen | Self::Mixed => None,
        }
    }
}

/// The answers of the phase before, and the one look at the checkout they were made under.
pub(super) struct Earlier {
    files: Arc<Files>,
    ignored: Option<Arc<Entries>>,
    answers: BTreeMap<Asked, String>,
    /// Questions answered from coordinator-shared pre-run metadata rather than executed under
    /// `files`. They can still serve as baseline settlers (since `kept` re-asks settlers fresh),
    /// but never as a settled target answer on their own.
    shared: BTreeSet<Asked>,
    /// Verified tool-probe stamps from the phase before, re-verified by file identity in the next
    /// phase without spawning the tool again while the checkout and tool state stay unchanged.
    stamps: BTreeMap<Asked, SharedEntry>,
    /// Coordinator-shared pre-run tool stamps inherited by a worker whose before-snapshot came from
    /// the coordinator; only consulted when `self.files` is pointer-identical to the after look and
    /// every binary and state stamp still verifies live.
    shared_stamps: Option<SharedMetadata>,
    /// True only during warm-hit confirmation (before any commands run), where stamped workspace
    /// metadata may be re-verified by file identity instead of re-running Cargo.
    confirming: bool,
}

impl Earlier {
    /// What a phase that took `moment` answered in `cells`. Nothing when its snapshots took more
    /// than one look, or none.
    pub(super) fn of(
        moment: Moment,
        cells: BTreeMap<Asked, AnswerCell>,
        shared: BTreeSet<Asked>,
        stamps: BTreeMap<Asked, SharedEntry>,
        shared_stamps: Option<SharedMetadata>,
        confirming: bool,
    ) -> Option<Self> {
        let Moment::One { files, ignored } = moment else {
            return None;
        };
        let answered = |cell: AnswerCell| match Arc::try_unwrap(cell) {
            Ok(cell) => cell.into_inner(),
            Err(cell) => cell.get().cloned(),
        };
        let answers = cells.into_iter().filter_map(|(asked, cell)| {
            let answer = answered(cell)?.ok()?;
            Some((asked, answer))
        });
        Some(Self {
            files,
            ignored,
            answers: answers.collect(),
            shared,
            stamps,
            shared_stamps,
            confirming,
        })
    }

    /// The earlier answer to `asked`, when the snapshot asking took the same look `files` that it
    /// was made under.
    pub(super) fn answer(&self, asked: &Asked, files: &Arc<Files>) -> Option<&str> {
        Arc::ptr_eq(&self.files, files)
            .then(|| self.answers.get(asked).map(String::as_str))
            .flatten()
    }

    /// Whether `asked` came from coordinator-shared pre-run metadata rather than running locally.
    pub(super) fn was_shared(&self, asked: &Asked) -> bool {
        self.shared.contains(asked)
    }

    /// Re-verifies a stamped tool probe from the phase before when the checkout look is unchanged
    /// and the resolved binary and its state files still match their recorded identities.
    pub(super) fn verified_stamp(
        &self,
        keys: &CaseKeys,
        asked: &Asked,
        query: &ToolQuery,
        launched: &BTreeMap<String, String>,
        files: &Arc<Files>,
    ) -> Option<(Result<String, String>, SharedEntry)> {
        if !Arc::ptr_eq(&self.files, files) {
            return None;
        }
        if let Some(entry) = self.stamps.get(asked) {
            let outcome = if self.confirming {
                shared::verify_confirm_entry(entry, query, launched)?
            } else {
                shared::verify_tool_entry(entry, query, launched)?
            };
            return Some((outcome, entry.clone()));
        }
        self.shared_stamps
            .as_ref()?
            .lookup_post_run_entry(keys, query, &asked.1, launched)
    }

    pub(super) fn ignored(&self) -> Option<&Entries> {
        self.ignored.as_deref()
    }
}

#[cfg(test)]
#[path = "kept/tests.rs"]
mod tests;

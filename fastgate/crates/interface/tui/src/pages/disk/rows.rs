//! What a row of the table is, and a number of bytes with what is known of it.

use super::folders::Folder;
use super::life::Why;
use crate::fmt;
use crate::model::sum::{Ratio, Sum};
use crate::model::totals::Range;
use fastgate_base::written::Written;
use fastgate_status::TargetDay;
use std::collections::BTreeSet;

/// The three ranges in the order of their columns.
pub(super) const RANGES: [Range; 3] = [Range::Today, Range::Week, Range::Month];

/// The column of a range.
pub(super) fn place(range: Range) -> usize {
    match range {
        Range::Today => 0,
        Range::Week => 1,
        Range::Month => 2,
    }
}

/// What a row stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum What {
    Project(String),
    /// A worktree of the open project, by its path.
    Tree(String),
    /// A check of the open project.
    Check {
        kind: String,
        target: String,
    },
    /// Build folders that no project's run ever named.
    Nobody,
    /// What no run wrote.
    Rest,
    Whole,
}

impl What {
    /// Whether the row counts the day of a check. `None` for a row that is no part of the runs.
    pub(super) fn counts(&self, open: Option<&str>, day: &TargetDay) -> Option<bool> {
        let here = open == Some(day.project.as_str());
        match self {
            Self::Project(id) => Some(day.project == *id),
            Self::Tree(path) => Some(here && day.worktree == *path),
            Self::Check { kind, target } => {
                Some(here && day.kind == *kind && day.target == *target)
            }
            Self::Nobody | Self::Rest | Self::Whole => None,
        }
    }
}

/// A number of bytes, and what is known of it.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Amount {
    Of(Sum),
    About(u64),
    Unknown(String),
    /// There is no such thing here.
    Not,
}

impl Amount {
    /// Counted, or at least so much.
    pub(super) fn of(bytes: u64, floor: bool) -> Self {
        Self::Of(Sum {
            known: bytes,
            missing: floor.into(),
            of: 2,
        })
    }

    pub(super) fn bytes(&self) -> Option<u64> {
        match self {
            Self::Of(sum) if !says_nothing(sum) => Some(sum.known),
            Self::About(bytes) => Some(*bytes),
            _ => None,
        }
    }

    /// `902 GB`, `902 GB+`, `~3,468 GB`, `unknown` or `—`.
    pub(super) fn show(&self) -> String {
        match self {
            Self::Of(sum) if says_nothing(sum) => fmt::UNKNOWN.into(),
            Self::Of(sum) => sum.show(fmt::disk),
            Self::About(bytes) => format!("~{}", fmt::disk(*bytes)),
            Self::Unknown(_) => fmt::UNKNOWN.into(),
            Self::Not => "—".into(),
        }
    }
}

/// "At least nothing" tells no more than `unknown`.
fn says_nothing(sum: &Sum) -> bool {
    sum.unknown() || (sum.known == 0 && !sum.exact())
}

/// One sum of many, which still knows what they miss.
pub(super) fn together(parts: impl Iterator<Item = Sum>) -> Sum {
    parts.fold(Sum::default(), |mut all, part| {
        all.add(part.known, part.missing, part.of);
        all
    })
}

/// A part and its whole, or why it is not known.
pub(super) type Share = Result<(u64, u64), Why>;

pub(super) struct Row {
    pub(super) what: What,
    pub(super) stored: Option<usize>,
    pub(super) name: String,
    /// To the SSD, in the order of [`RANGES`].
    pub(super) wrote: [Amount; 3],
    /// In the range looked at: to the SSD and to RAM, and saved by reuse. `None` for a row that
    /// is no part of the runs.
    pub(super) bytes: Option<Written>,
    /// Its bytes in the range looked at and those of the whole disk, or in a project those of the
    /// project, or why one is not known.
    pub(super) share: Share,
    /// Every command of the range, also a stopped one, because it wrote as well. In a project, how
    /// often its checks ran.
    pub(super) runs: Option<u64>,
    /// How often a target used an earlier pass in the range, and so wrote nothing.
    pub(super) reused: u64,
    pub(super) a_run: Ratio,
    pub(super) folders: Amount,
    /// What its targets wrote in the range, the largest first.
    pub(super) targets: Vec<(String, Sum)>,
    /// The same for its worktrees.
    pub(super) trees: Vec<(String, Sum)>,
    /// Its build folders with the names of their worktrees, the unused ones first.
    pub(super) held: Vec<(String, Folder)>,
}

impl Row {
    /// How many worktrees wrote in the range or hold build folders.
    pub(super) fn places(&self) -> usize {
        let wrote = self.trees.iter().map(|(name, _)| name);
        let held = self.held.iter().map(|(name, _)| name);
        wrote.chain(held).collect::<BTreeSet<_>>().len()
    }
}

//! What a row of the table is, and a number of bytes with what is known of it.

use super::folders::Folder;
use super::life::Why;
use crate::fmt;
use crate::model::sum::{Ratio, Sum};
use crate::model::totals::Range;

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
    /// Build folders that no project's run ever named.
    Nobody,
    /// The projects that the filter hides.
    Others(usize),
    /// What no run wrote.
    Rest,
    Whole,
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
            Self::Of(sum) if !sum.unknown() => Some(sum.known),
            Self::About(bytes) => Some(*bytes),
            _ => None,
        }
    }

    /// `902 GB`, `902 GB+`, `~3,468 GB`, `unknown` or `—`.
    pub(super) fn show(&self) -> String {
        match self {
            Self::Of(sum) => sum.show(fmt::disk),
            Self::About(bytes) => format!("~{}", fmt::disk(*bytes)),
            Self::Unknown(_) => fmt::UNKNOWN.into(),
            Self::Not => "—".into(),
        }
    }
}

/// One sum of many, which still knows what they miss.
pub(super) fn together(parts: impl Iterator<Item = Sum>) -> Sum {
    parts.fold(Sum::default(), |mut all, part| {
        all.add(part.known, part.missing, part.of);
        all
    })
}

pub(super) struct Row {
    pub(super) what: What,
    pub(super) stored: Option<usize>,
    pub(super) name: String,
    /// In the order of [`RANGES`].
    pub(super) wrote: [Amount; 3],
    /// Its bytes in the range looked at and those of the whole disk, or why one is not known.
    pub(super) share: Result<(u64, u64), Why>,
    /// Every command of the range, also a stopped one, because it wrote as well.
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

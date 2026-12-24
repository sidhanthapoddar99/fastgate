//! What moved between two looks, told apart for a reader that says whose work it touches.

use super::changes::moved;
use super::{Files, Kind};
use crate::Unkeyable;
use std::time::Instant;

/// What a later look finds other than an earlier one did.
pub struct Moves {
    pub files: Vec<Move>,
    /// HEAD is elsewhere, or was in between: a commit, another branch or a reset.
    pub head: bool,
    /// Git has something else staged.
    pub staged: bool,
}

/// A listed file whose revision moved, or that came or went.
pub struct Move {
    /// Relative to the checkout's top.
    pub path: String,
    /// Whether what it holds is other now. If not, it was written with the bytes that it had, or
    /// written twice.
    pub other: bool,
    /// Whether Git lists it only as a file that it would add.
    pub untracked: bool,
    /// Whether a link was written here or taken away, so what it leads to may be another thing.
    /// An edit of the file behind a link moves the link too, but writes none.
    pub relinked: bool,
}

impl Files {
    /// Looks again as [`Files::again`] does: this moment's look with what moved since this one
    /// began, or `None` when nothing did.
    pub fn next(&self, until: Instant) -> Result<Option<(Self, Moves)>, Unkeyable> {
        let later = self.later(until)?;
        Ok(later.map(|(later, _)| {
            let moves = later.moves_since(self);
            (later, moves)
        }))
    }

    fn moves_since(&self, earlier: &Self) -> Moves {
        let holds = |files: &Self, path: &str| {
            let seen = files.table.at(path);
            let seen = seen.map(|seen| (seen.kind, seen.executable, seen.digest));
            (seen, files.table.refused.get(path).cloned())
        };
        let files = moved(&earlier.table, &self.table).into_iter();
        let files = files.filter_map(|path| {
            let path = fastgate_base::path::slashes(&path)?;
            let listed = |files: &Self| files.table.position(&path).is_some();
            let link = |files: &Self| {
                let seen = files.table.at(&path);
                seen.filter(|seen| seen.kind == Kind::Link)
                    .map(|seen| seen.stamp)
            };
            Some(Move {
                relinked: link(self) != link(earlier),
                other: listed(self) != listed(earlier)
                    || holds(self, &path) != holds(earlier, &path),
                untracked: self.is_untracked(&path) || earlier.is_untracked(&path),
                path,
            })
        });
        Moves {
            files: files.collect(),
            head: self.heads != earlier.heads,
            staged: self.index != earlier.index,
        }
    }
}

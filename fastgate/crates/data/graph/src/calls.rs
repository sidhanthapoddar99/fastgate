//! The calls. Nothing outside this crate knows the bytes, so another store can stand behind them.

use crate::model::{
    Added, Chosen, Detail, Entry, Name, NameSet, Piece, Print, Proof, Snapshot, Way, Work, Worktree,
};
use std::collections::HashMap;
use std::fmt;
use std::io;
use std::path::PathBuf;

/// Why a call gave no answer. None of them is a reason to stop a run: without an answer, the work
/// runs.
#[derive(Debug)]
pub enum Trouble {
    /// `path` could not be `what`.
    Disk {
        path: PathBuf,
        what: &'static str,
        why: io::Error,
    },
    /// The bytes on the disk are not what was written. Everything the graph said is void, and
    /// `Graph::start_over` makes a new one.
    Spoiled { path: PathBuf, what: &'static str },
    /// Another process started over. Numbers from before mean nothing in the new graph.
    Renewed,
    /// The disk is full, and not even the kept room could take what ends a proof.
    Full,
    /// The caller named something that this graph never gave out.
    Unknown(&'static str),
}

impl Trouble {
    /// Whether the disk had no room.
    pub fn is_full(&self) -> bool {
        use io::ErrorKind::{FileTooLarge, QuotaExceeded, StorageFull};
        match self {
            Self::Disk { why, .. } => {
                matches!(why.kind(), StorageFull | QuotaExceeded | FileTooLarge)
            }
            other => matches!(other, Self::Full),
        }
    }
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disk { path, what, why } => {
                write!(f, "{} could not be {what}: {why}", path.display())
            }
            Self::Spoiled { path, what } => write!(f, "{} is spoiled: {what}", path.display()),
            Self::Renewed => f.write_str("another process started the run graph over"),
            Self::Full => f.write_str("the disk is full, and the run graph could not note it"),
            Self::Unknown(what) => write!(f, "the run graph never gave out this {what}"),
        }
    }
}

impl std::error::Error for Trouble {}

pub type Answer<T> = Result<T, Trouble>;

/// What a fold did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Folded {
    /// The log has gone into the packed files.
    Done,
    /// Another process is at it.
    Busy,
    /// The caller asked to stop. Nothing changed.
    GivenUp,
}

/// A file whose content is not the same in two snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Changed {
    pub name: Name,
    pub old: Print,
    pub new: Print,
}

/// The run graph of one project, which many processes read and write at once.
///
/// **What decides**: [`find`](Self::find), [`accept`](Self::accept), [`entries`](Self::entries),
/// [`detail`](Self::detail) and [`text`](Self::text). A green counts only when its attempt started
/// after the last red of its scope and after the last withdrawal of its name. **What only
/// advises**: the other questions. A wrong answer there costs time and never gives a green.
pub trait RunGraph {
    /// Writes `piece`. When it [must last](Piece::must_last), it is on the disk on return.
    fn add(&mut self, piece: &Piece) -> Answer<Added>;

    /// What is known of each of `works`, all from one moment.
    fn find(&mut self, works: &[Print]) -> Answer<Vec<Option<Work>>>;

    /// Whether each proof still counts, all from one moment in which nobody writes. A run asks for
    /// all its proofs together before it acts on them, because a red may have come since it looked.
    /// An attempt that is not over says nothing against a proof that a run already has: its red is
    /// written before anybody hears of it.
    fn accept(&mut self, chosen: &[Chosen]) -> Answer<Vec<bool>>;

    /// What a set holds, by role and then by name.
    fn entries(&mut self, set: NameSet) -> Answer<Vec<Entry>>;

    /// The version and the bytes of a detail.
    fn detail(&mut self, detail: Detail) -> Answer<(u16, Vec<u8>)>;

    /// The number of each name, by the print of its kind and text.
    fn numbers(&mut self, names: &[Print]) -> Answer<Vec<Option<Name>>>;

    /// The kind and the text of a name.
    fn text(&mut self, name: Name) -> Answer<(u8, Vec<u8>)>;

    /// `from` and every name that hangs on them, or that they hang on, by number. A name hangs on
    /// what it read, and what a work made or found hangs on that work. It follows every set that a
    /// name ever had, so it can say too much and never too little. The way up looks at every set.
    fn walk(&mut self, from: &[Name], way: Way) -> Answer<Vec<Name>>;

    /// Every worktree that was written, by the print of its path.
    fn worktrees(&mut self) -> Answer<Vec<Worktree>>;

    /// The worktree with the print `path`, when it was written.
    fn worktree(&mut self, path: Print) -> Answer<Option<Worktree>> {
        let mut all = self.worktrees()?.into_iter();
        Ok(all.find(|worktree| worktree.path == path))
    }

    /// Every file that a snapshot knows with its content, by name. A file that is gone is left out.
    fn contents(&mut self, at: Snapshot) -> Answer<Vec<(Name, Print)>>;

    /// Moves what was written into the packed files. Others read and write meanwhile. `stop` is
    /// asked now and then.
    fn fold(&mut self, stop: &dyn Fn() -> bool) -> Answer<Folded>;

    /// The files of `set` whose content is not the same in the two snapshots, by name.
    fn difference(&mut self, old: Snapshot, new: Snapshot, set: NameSet) -> Answer<Vec<Changed>> {
        let old: HashMap<Name, Print> = self.contents(old)?.into_iter().collect();
        let new: HashMap<Name, Print> = self.contents(new)?.into_iter().collect();
        let mut names: Vec<Name> = self.entries(set)?.into_iter().map(|e| e.name).collect();
        names.sort_unstable();
        names.dedup();
        let of = |files: &HashMap<Name, Print>, name| files.get(&name).copied().unwrap_or_default();
        let changed = names.into_iter().map(|name| Changed {
            name,
            old: of(&old, name),
            new: of(&new, name),
        });
        Ok(changed.filter(|c| c.old != c.new).collect())
    }
}

/// Whether each of `found` still has the proof that was chosen from it.
pub(crate) fn still(chosen: &[Chosen], found: &[Option<Work>]) -> Vec<bool> {
    let holds = |(c, work): (&Chosen, &Option<Work>)| {
        let same = |p: &Proof| p.outcome.proof == c.proof && p.outcome.asked == c.asked;
        work.as_ref()
            .is_some_and(|work| work.proofs.iter().any(same))
    };
    chosen.iter().zip(found).map(holds).collect()
}

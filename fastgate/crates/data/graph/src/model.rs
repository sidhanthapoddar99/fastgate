//! What the graph is made of, in the words that its callers use.

use std::fmt;

/// Sixteen bytes that stand for something: a work, a proof, a file's content, a name. The caller
/// makes them, and the graph compares all of them.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Print(pub [u8; 16]);

impl Print {
    /// The content of a file that is not there. In an optional place it means nothing.
    pub const ABSENT: Self = Self([0; 16]);

    pub(crate) fn key(self) -> u128 {
        u128::from_be_bytes(self.0)
    }

    pub(crate) fn from_key(key: u128) -> Self {
        Self(key.to_be_bytes())
    }
}

impl fmt::Debug for Print {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:032x}", self.key())
    }
}

/// The number of a name: a file, a folder's listing, a group of files, a program, a target, a case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name(pub(crate) u32);

/// The number of a list of names, which never changes: what some work read, or what it found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NameSet(pub(crate) u32);

/// The number of a detail, which never changes: some bytes that only the caller can read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Detail(pub(crate) u32);

/// The number of what the files of a worktree were at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Snapshot(pub(crate) u32);

/// A place in the order in which the graph was written. A later record has a larger one, and 0 is
/// before everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Seq(pub(crate) u64);

/// One entry of a set. The role is the caller's own byte: a program, a config, a skipped case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Entry {
    pub role: u8,
    pub name: Name,
}

/// Names that are added in the order of their paths get numbers in a row, which keeps every set
/// that holds a whole folder small.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewName {
    pub kind: u8,
    /// Stands for the kind and the text together.
    pub print: Print,
    /// Bytes, because a path need not be UTF-8.
    pub text: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSet {
    /// Stands for the whole list.
    pub print: Print,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDetail {
    /// Stands for the version and the bytes together.
    pub print: Print,
    /// Of the caller's own format, so that a reader can refuse one that it does not know.
    pub version: u16,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSnapshot {
    pub parent: Option<Snapshot>,
    /// The files whose content is not the parent's. One that is gone has [`Print::ABSENT`]. When a
    /// file stands here twice, the later one counts.
    pub files: Vec<(Name, Print)>,
}

/// Says that a work is about to run. It is written before the first process starts, and it is the
/// block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Start {
    pub work: Print,
    pub name: Name,
    /// What a failure of this work counts for. It is at least as wide as the work: works that ask
    /// the same thing in another way share it. A work keeps its scope.
    pub scope: Print,
    /// The run whose life is that of the attempt.
    pub run: u64,
}

/// An attempt that has been started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Attempt {
    pub work: Print,
    pub scope: Print,
    pub started: Seq,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct End {
    pub attempt: Attempt,
    pub how: How,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum How {
    /// It was stopped before it saw any failure. Nothing is left of it.
    Stopped,
    /// Its process is gone and nobody knows what it saw, or it was stopped after a failure. That
    /// counts as a red from now on, and not from its start.
    Lost,
    Judged(Outcome),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum State {
    Green,
    Red,
    /// Red and then green. The red counts.
    Flaky,
}

/// The work that a run discovered, such as the cases of a test program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Found {
    pub names: NameSet,
    /// Whether the list is known to be whole. One that is not can prove nothing.
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// Stands for the work together with all that is known only after it ran.
    pub proof: Print,
    /// Stands for what was asked for.
    pub asked: Print,
    pub reads: NameSet,
    pub found: Option<Found>,
    pub state: State,
    pub run: u64,
    /// The time, in the caller's own unit.
    pub at: u64,
    /// The one worktree it holds for. [`Print::ABSENT`] for every worktree.
    pub tied: Print,
    pub snapshot: Option<Snapshot>,
    /// All outputs and their contents.
    pub made: Vec<(Name, Print)>,
    /// What else the caller needs to judge it, each under a byte of the caller's: what was asked in
    /// full, how it was built, where it comes from.
    pub details: Vec<(u8, Detail)>,
}

/// A green that waits for the word of another process, such as that a service which the work shared
/// has ended well. [`Graph::waiting`](crate::Graph::waiting) makes it, and [`Piece::waited`] tells
/// it once the word is there. Its attempt ends as [`How::Stopped`] meanwhile, so it holds nobody up,
/// and when the word never comes, nothing is left of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    /// The graph that it was made in, because its numbers say nothing in another one.
    pub(crate) life: u64,
    pub(crate) attempt: Attempt,
    pub(crate) outcome: Outcome,
}

/// A stored outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proof {
    pub outcome: Outcome,
    /// The place of the start of its attempt.
    pub started: Seq,
    pub seq: Seq,
}

/// An attempt that has not ended. Whoever finds that its run is dead ends it as [`How::Lost`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Open {
    pub started: Seq,
    pub work: Print,
    pub run: u64,
}

/// What is known of a work at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Work {
    pub name: Name,
    pub scope: Print,
    /// The last failure in its scope.
    pub last_red: Seq,
    /// The last time that all proofs of its name were withdrawn.
    pub withdrawn: Seq,
    /// The attempts in its scope that have not ended, oldest first.
    pub open: Vec<Open>,
    /// The greens that no later red and no withdrawal ended, oldest first. Of several that say the
    /// same, only the one whose attempt started last. Ask [`Work::answers`] whether one may be used.
    pub proofs: Vec<Proof>,
    /// The newest outcome, whatever it says.
    pub last: Option<Proof>,
}

impl Work {
    /// The proofs that may answer. There are none while an attempt other than `mine` is open in the
    /// scope, also one of the same run, because it may have seen a red that is not written yet.
    pub fn answers(&self, mine: Option<Seq>) -> &[Proof] {
        if self.open.iter().any(|open| Some(open.started) != mine) {
            return &[];
        }
        &self.proofs
    }
}

/// A proof that a run rested on, to ask at its end whether it still counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chosen {
    pub work: Print,
    pub proof: Print,
    pub asked: Print,
    /// The start of the asker's own attempt in that scope, if it has one.
    pub mine: Option<Seq>,
}

/// What a worktree used last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    /// Stands for its path.
    pub path: Print,
    pub snapshot: Snapshot,
    /// For each name of a work, the work it used last. A new record adds to the ones before it.
    pub used: Vec<(Name, Print)>,
}

/// What one call writes. All of it counts, or nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Piece {
    pub names: Vec<NewName>,
    pub sets: Vec<NewSet>,
    pub details: Vec<NewDetail>,
    /// Names that have a set and no outcome, such as a group of files.
    pub groups: Vec<(Name, NameSet)>,
    pub snapshots: Vec<NewSnapshot>,
    pub starts: Vec<Start>,
    /// Names whose proofs are all void from here on: a red over files that nobody knows any more.
    pub withdrawn: Vec<Name>,
    /// Scopes in which something failed, also when a retry may still turn green. A failure is
    /// written when it is seen, and its attempt goes on.
    pub reds: Vec<Print>,
    pub ends: Vec<End>,
    /// Greens whose word has come. Each counts from the start of its attempt, as if that had been
    /// open until now, so a red or a withdrawal since then refuses it.
    pub waited: Vec<Waiting>,
    pub worktrees: Vec<Worktree>,
}

impl Piece {
    /// Whether it takes proofs away, as every failure does. Then it is on the disk when the call
    /// returns, together with all that was written before it. The rest reaches the disk later. A
    /// green that a power cut takes costs one more run, and the start of its attempt was written
    /// before it. An attempt whose start is lost has told nobody anything.
    pub fn must_last(&self) -> bool {
        let takes = |end: &End| match &end.how {
            How::Stopped => false,
            How::Lost => true,
            How::Judged(outcome) => outcome.state != State::Green,
        };
        !self.withdrawn.is_empty() || !self.reds.is_empty() || self.ends.iter().any(takes)
    }
}

/// What a call wrote, in the order of the piece.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Added {
    /// One for each name of the piece, also for those that the graph knew.
    pub names: Vec<Name>,
    pub sets: Vec<NameSet>,
    pub details: Vec<Detail>,
    pub snapshots: Vec<Snapshot>,
    pub attempts: Vec<Attempt>,
    /// Greens that came too late: a red or a withdrawal is newer than the start of their attempt, or
    /// they waited for so long that the graph was begun anew. Their attempts are closed, and nothing
    /// else of them was kept.
    pub refused: Vec<Attempt>,
    /// The disk is full, and only what takes proofs away was written: starts, withdrawals and reds,
    /// and the ends of attempts without what they proved. Of the lists only the attempts are filled.
    pub only_blocks: bool,
}

/// The direction of a walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// From a file to all that rests on it.
    Up,
    /// From a target to all that it rests on.
    Down,
}

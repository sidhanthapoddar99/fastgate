//! The tables of the graph, in the log's memory and in the packed files alike.

/// Things that get a number when they are made and never change after that.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Thing {
    Name,
    Set,
    Detail,
    Snapshot,
}

/// The next number of each kind of thing.
pub(crate) type Counts = [u32; THINGS.len()];

pub(crate) const THINGS: [Thing; 4] = [Thing::Name, Thing::Set, Thing::Detail, Thing::Snapshot];
/// The things that are also found by their print.
pub(crate) const PRINTED: [Thing; 3] = [Thing::Name, Thing::Set, Thing::Detail];

/// What is kept under a print of 16 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Keyed {
    /// The number of a printed thing.
    Number(Thing),
    /// Name, scope and outcomes of a work.
    Work,
    /// Last red and open attempts of a scope.
    Scope,
    /// What a worktree used last, by the print of its path.
    Worktree,
}

pub(crate) const KEYED: [Keyed; 6] = [
    Keyed::Number(Thing::Name),
    Keyed::Number(Thing::Set),
    Keyed::Number(Thing::Detail),
    Keyed::Work,
    Keyed::Scope,
    Keyed::Worktree,
];

/// Lists that are always read as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Whole {
    /// What each name read, found and made.
    Links,
    /// When the proofs of a name were withdrawn.
    Withdrawn,
}

pub(crate) const TABLES: usize = THINGS.len() + KEYED.len() + 2;

impl Thing {
    pub(crate) fn place(self) -> usize {
        self as usize
    }

    /// How many share a block. The block of a thing follows from its number.
    pub(crate) fn in_block(self) -> u32 {
        match self {
            Self::Name => 128,
            Self::Set => 64,
            Self::Detail | Self::Snapshot => 16,
        }
    }

    /// Whether each one is written as what differs from the one before it.
    pub(crate) fn shares_front(self) -> bool {
        self == Self::Name
    }

    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Set => "set",
            Self::Detail => "detail",
            Self::Snapshot => "snapshot",
        }
    }
}

impl Keyed {
    pub(crate) fn place(self) -> usize {
        THINGS.len()
            + match self {
                Self::Number(thing) => thing.place(),
                Self::Work => 3,
                Self::Scope => 4,
                Self::Worktree => 5,
            }
    }

    /// The length of a value where all have the same.
    pub(crate) fn width(self) -> Option<usize> {
        matches!(self, Self::Number(_)).then_some(4)
    }
}

impl Whole {
    pub(crate) fn place(self) -> usize {
        THINGS.len() + KEYED.len() + self as usize
    }
}

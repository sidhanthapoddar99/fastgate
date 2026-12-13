//! Parts of one target that keep a pass of their own: a test file, a package, a test program. A
//! runner that knows its target's parts offers them to the run's [`Splitter`] before it starts its
//! tests, and runs only the ones the answer names.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::SystemTime;

/// One part of a target, with what decides whether its earlier pass still holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    /// The part's name, which is the group of its cases.
    pub id: String,
    /// The source files that reach the part, relative to the checkout. Only files that a compiler
    /// or the import scan reads: a data file stays with the target, so every part sees it.
    pub files: BTreeSet<PathBuf>,
    /// Named values no source file holds, such as a package's build ID or a test program's hash.
    pub facts: Vec<(String, String)>,
    /// Which of the target's other files the part's key holds too.
    pub rest: Rest,
}

/// How a part's key treats the files that no part of its target claims.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rest {
    /// The key holds them all, because the part may read any of them.
    #[default]
    Held,
    /// The key leaves them out, because the tool itself names every other file the part reads, in
    /// [`PieceEnd::extra`].
    Named,
}

/// Every part of one target, and the source files that belong to no single one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pieces {
    /// What a person calls one part, such as `file` or `package`.
    pub noun: &'static str,
    pub pieces: Vec<Piece>,
    /// Source files that every part reads, such as a test setup file and what it imports. A part
    /// never claims one.
    pub everywhere: BTreeSet<PathBuf>,
    /// Source files that reach a part only through a product its facts hold.
    pub built_in: BTreeSet<PathBuf>,
    pub graph: Graph,
}

/// Who says which files reach which part, which decides how far the answer is trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Graph {
    /// The build tool, so a gate may trust a pass made of parts.
    Built,
    /// fastgate's own scan of the imports, which can miss one, so a gate runs the whole target.
    Scanned,
}

/// What a target runs of its parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Split {
    /// All of it, with its own command line, and why.
    Whole(String),
    /// The parts `run` names. The `kept` ones start nothing, because their passes still hold.
    Part { run: Vec<String>, kept: Vec<Kept> },
}

/// A part whose earlier pass still holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub id: String,
    /// The run that made the pass, and when.
    pub origin: String,
    pub saved: SystemTime,
    pub passed: usize,
    pub skipped: usize,
}

/// How one part that ran ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PieceEnd {
    /// Whether the tool itself said that the part ran to its end. Only then may its pass be kept.
    pub finished: bool,
    /// What the tool says the part read beyond its files. The pass holds only while each is the
    /// same.
    pub extra: Vec<Seen>,
}

/// One thing a tool says a part read.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Seen {
    /// A file's content, or that it is absent.
    File(PathBuf),
    /// The names in a folder.
    Names(PathBuf),
    /// An environment variable's value, by its name.
    Env(String),
}

/// Decides which parts of a target run again.
pub trait Splitter: Sync {
    /// What to run of `pieces`, or of a target whose runner says why it cannot tell its parts. The
    /// answer is always safe to follow: a part whose pass may not hold is in the run.
    fn split(&self, pieces: Result<Pieces, String>) -> Split {
        Split::Whole(match pieces {
            Ok(_) => "keeping parts of a target is not built yet in this version".into(),
            Err(why) => why,
        })
    }
}

/// The splitter of a run that keeps no parts: every target runs whole.
pub struct KeepsNone;

impl Splitter for KeepsNone {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_that_keeps_no_parts_runs_every_target_whole_and_says_why() {
        let piece = Piece {
            id: "tests/a.py".into(),
            files: [PathBuf::from("tests/a.py")].into(),
            facts: Vec::new(),
            rest: Rest::default(),
        };
        let pieces = Pieces {
            noun: "file",
            pieces: vec![piece],
            everywhere: BTreeSet::new(),
            built_in: BTreeSet::new(),
            graph: Graph::Scanned,
        };
        let Split::Whole(why) = KeepsNone.split(Ok(pieces)) else {
            panic!("a part was kept");
        };
        assert!(why.contains("not built yet"), "{why}");
        assert_eq!(
            KeepsNone.split(Err("the config collects its own tests".into())),
            Split::Whole("the config collects its own tests".into())
        );
    }
}

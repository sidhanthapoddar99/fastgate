//! The run graph of one project: what each piece of work read, found and made, and which of its
//! outcomes still count. Many processes read and write it at once.
//!
//! It is a log with packed files below it. Writing adds one frame to the log. A fold moves the log
//! into the packed files now and then, while others go on reading and writing. A green is only
//! given back when its attempt started after the last failure in its scope, and when all its bytes
//! are what was written. Whatever is in doubt gives an error or no answer, and then the work runs.

mod calls;
mod check;
mod format;
mod graph;
mod log;
mod model;
mod pack;

#[cfg(test)]
mod tests;

pub use calls::{Answer, Changed, Folded, RunGraph, Trouble};
pub use graph::Graph;
pub use model::{
    Added, Attempt, Chosen, Detail, End, Entry, Found, How, Name, NameSet, NewDetail, NewName,
    NewSet, NewSnapshot, Open, Outcome, Piece, Print, Proof, Seq, Snapshot, Start, State, Waiting,
    Way, Work, Worktree,
};

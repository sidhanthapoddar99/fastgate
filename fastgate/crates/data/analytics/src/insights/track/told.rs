//! The entries that say something themselves: the warnings that runs give, and the findings that a
//! look at the recorded runs makes. A suggestion of a detector says nothing here, because each look
//! works it out anew.

use super::{GATE, parts};
use crate::insights::to_do;
use fastgate_diag::{Cost, codes};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// The word in the key of a warning that a run gave.
pub const WARNING: &str = "warning";
/// The word in the key of a finding from the recorded runs.
pub const FINDING: &str = "finding";
/// The word in the key of a whole kind of entry, which a person ignores by its code.
pub const CODE: &str = "code";

/// What a warning or a finding said when it was last seen.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Told {
    /// The check that it holds for until that check runs again.
    pub check: Option<String>,
    /// What it is about.
    pub subject: String,
    pub cost: Option<Cost>,
    pub cause: String,
    /// The one thing to do.
    pub next: String,
}

/// An entry that a look or a run held.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Held {
    pub key: String,
    pub told: Option<Told>,
}

/// What a run said of its project.
#[derive(Clone, Debug, Default)]
pub struct Warned {
    pub held: Vec<Held>,
    /// The checks that it started, so their older warnings hold no more when it did not repeat them.
    pub ran: BTreeSet<String>,
    /// The keys of the findings that it disproved.
    pub ended: BTreeSet<String>,
}

/// Who finds an entry, and so who can miss it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    /// A detector over the kept history.
    Insight,
    /// A look at what the recorded runs wrote, built and read.
    Finding,
    /// A run that gives a warning.
    Run,
    /// A person who ignores a whole kind.
    Code,
}

/// Who finds the entry with this key; `None` when this fastgate makes no such entry.
pub fn source(key: &str) -> Option<Source> {
    let parts = parts(key)?;
    let known = || codes::find(parts.code).is_some();
    match parts.kind {
        "test" | "lint" | "typecheck" | GATE => {
            to_do(parts.code, parts.subject).map(|_| Source::Insight)
        }
        FINDING => known().then_some(Source::Finding),
        WARNING => known().then_some(Source::Run),
        CODE => known().then_some(Source::Code),
        _ => None,
    }
}

/// The key of every entry with this code.
pub fn ignored_code(code: &str) -> String {
    super::key_of(code, CODE, "", None)
}

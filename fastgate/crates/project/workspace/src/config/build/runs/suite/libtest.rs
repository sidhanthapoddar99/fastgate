//! More words for the test programs of a Rust target.

use super::{Owned, code, owned};
use crate::config::de::Sourced;
use fastgate_diag::Diagnostic;

const OWNED: &[Owned] = &[
    Owned {
        flags: &[
            "--exact",
            "--format",
            "--logfile",
            "--color",
            "--list",
            "--show-output",
            "--nocapture",
            "--no-capture",
            "--quiet",
            "-q",
        ],
        why: "it reads the result of each test from what the program writes",
    },
    Owned {
        flags: &["--test-threads"],
        why: "the run decides how many tests run at once; `parallel: false` runs one at a time",
    },
    Owned {
        flags: &["--ignored", "--include-ignored"],
        why: "`ignored` says which of these tests run",
    },
    Owned {
        flags: &["--skip"],
        why: "`except` leaves tests out",
    },
];

pub(in crate::config::build::runs) fn check(flags: &[Sourced<String>]) -> Vec<Diagnostic> {
    // The first word is the value of no flag, so without a dash it is a part of a test's name.
    let name = flags.first().filter(|flag| !flag.value.starts_with('-'));
    let name = name.map(|at| at.diagnostic(&code::BAD_VALUE, "`only` picks tests by their names"));
    let kept = flags.iter().filter_map(|flag| owned(flag, OWNED));
    name.into_iter().chain(kept).collect()
}

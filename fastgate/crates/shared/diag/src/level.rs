//! How serious an entry of `fastgate improve` is, and who can set one aside.
//!
//! An entry is a finding from the recorded runs or a warning that a run gave. This is the one place
//! that says which of them are warnings, which hold for one computer alone, and which nobody can
//! ignore.

use crate::Code;
use crate::codes::{cli, config, home, lint, queue, run, select};
use serde::{Deserialize, Serialize};

/// A warning is shown after every run, a suggestion only when somebody asks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    Warning,
    #[default]
    Suggestion,
}

impl Level {
    /// The word that documents and the terminal carry.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Warning => "warning",
            Self::Suggestion => "suggestion",
        }
    }
}

/// The findings from recorded runs that are warnings. Every other finding is a suggestion, and every
/// warning that a run gives is a warning here too. A code becomes a warning by one line here.
const FOUND: &[&Code] = &[
    // What an edit or a commit builds again.
    &run::REBUILT_PROGRAMS,
    &run::BUILT_FOR_GIT,
    // What the RAM of this computer could take.
    &run::RAM_BUDGET_UNUSED,
    &run::RAM_BUDGET_UNSET,
];

/// The level of a finding from recorded runs.
pub fn of_finding(code: &str) -> Level {
    match FOUND.iter().any(|known| known.id == code) {
        true => Level::Warning,
        false => Level::Suggestion,
    }
}

/// What holds for one computer alone. Whoever ignores such an entry says nothing for the others who
/// work on the project, so the project's own file never names it.
const OF_THIS_COMPUTER: &[&Code] = &[
    &cli::TERMINAL,
    &config::MOVED_RESERVE,
    &config::NO_RUNTIME_WATCH,
    &config::UNKNOWN_VARIABLE,
    &home::HOME_IO,
    &home::NOT_DURABLE,
    &home::OPEN_TO_OTHERS,
    &queue::DISK_LOW,
    &queue::ESTIMATE_ABOVE,
    &queue::NOT_MEASURED,
    &queue::QUEUE_IO,
    &run::NO_GUARD,
    &run::RAM_BUDGET_UNSET,
    &run::RAM_BUDGET_UNUSED,
];

/// Whether an entry with this code is about this computer and not about the project.
pub fn of_this_computer(code: &str) -> bool {
    OF_THIS_COMPUTER.iter().any(|known| known.id == code)
}

/// The warnings that say a result or a pass may be wrong, each with the reason that `ignored` is
/// refused with.
const ALWAYS_SHOWN: &[(&Code, &str)] = &[
    (
        &config::CTEST_READS,
        "a pass can stay green after an edit to a header that it does not count",
    ),
    (
        &config::LOCAL_CHANGES_GATE,
        "the same commit can get another answer in a fresh checkout",
    ),
    (
        &lint::INPUT_CHANGED,
        "the result can be for other files than the ones there now",
    ),
    (
        &queue::CAP_HIT_WITH_FAILURE,
        "the failure can come from the memory limit and not from the code",
    ),
    (&run::NOT_RUN, "a test that was chosen gave no result"),
    (
        &run::PASS_NOT_WITHDRAWN,
        "an older pass can still answer for a check that failed",
    ),
    (
        &run::OTHER_COMPILER,
        "the result can be for another Rust than the one that the project pins",
    ),
    (
        &run::PROGRAM_REPLACED,
        "the result can mix tests of two builds",
    ),
    (
        &run::SHARED_BUILD_CHANGED,
        "the result can be for the code before an edit",
    ),
    (&run::STORED_PASS_WRONG, "a stored pass was wrong"),
    (
        &select::TEST_INPUTS_UNKNOWN,
        "a pass can miss an edit to a file that the tests read",
    ),
    (
        &select::WRAPPER_UNSEEN,
        "a pass can stay green after a change to the wrapper's program",
    ),
];

/// Why nobody can ignore a warning with this code; `None` when they can.
pub fn always_shown(code: &str) -> Option<&'static str> {
    let mut all = ALWAYS_SHOWN.iter();
    all.find(|(known, _)| known.id == code).map(|(_, why)| *why)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ram_findings_are_warnings_about_this_computer() {
        for code in ["FG6928", "FG6929"] {
            assert_eq!(of_finding(code), Level::Warning, "{code}");
            assert!(of_this_computer(code), "{code}");
            assert_eq!(always_shown(code), None, "{code}");
        }
        assert_eq!(of_finding("FG6910"), Level::Suggestion);
    }

    /// The way a project is cut into packages is the same for everybody, so its file holds it.
    #[test]
    fn a_costly_package_is_a_warning_about_the_project() {
        for code in ["FG6924", "FG6930"] {
            assert_eq!(of_finding(code), Level::Warning, "{code}");
            assert!(!of_this_computer(code), "{code}");
        }
    }

    #[test]
    fn a_doubtful_result_is_always_shown_and_says_why() {
        assert_eq!(always_shown("FG6037"), Some("a stored pass was wrong"));
        assert_eq!(always_shown("FG2046"), None);
        let named = ALWAYS_SHOWN.iter().map(|(code, _)| code.id);
        let both: Vec<_> = named.filter(|id| of_this_computer(id)).collect();
        assert!(both.is_empty(), "{both:?}");
    }
}

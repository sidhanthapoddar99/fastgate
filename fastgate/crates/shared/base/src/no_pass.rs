//! Why a check looked for no pass, in the words that a run reports and the analysis of many runs
//! reads back.

/// The config says so.
pub const ASKED_FOR: &str = "the target says `reuse: false`, so it always runs";
pub const MISSING_READS: &str = "the check has no `reads`, so it always runs";
/// A check that always runs, and has a pass that only a run of the whole project with nothing else
/// to do takes.
pub const KEPT_FOR_A_GATE: &str = "a pass matches, but the target says `reuse: false`, and only a \
                                   run of several kinds that names no check and has nothing else \
                                   to do answers from it";
pub const KEPT_WITHOUT_READS: &str = "a pass matches, but the check has no `reads`, and only a run \
                                      of several kinds that names no check and has nothing else \
                                      to do answers from it";
/// Its parts have the passes, so it lacks none.
pub const PARTS: &str = "each part keeps its own pass";
/// The run looked for none of any check.
pub const NOT_LOOKED: &str = "the run did not look for a pass";
/// Starts the reason of a check that has a pass, which did not count this time.
pub const ONE_PASS: &str = "the matching pass";
/// Starts the reason of a check that has none, because its last run kept none.
pub const NONE: &str = "the check has no pass";

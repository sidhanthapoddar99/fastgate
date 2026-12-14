//! Whether a run reuses verified passes: it does unless `--no-cache` or `[cache] reuse = false` says
//! not to. `--cache` asks for nothing more, and stays so the scripts that pass it keep working.
//! `--cache-shadow` reuses nothing and records what reuse would have done.

use crate::selection::reuses_nothing;
use clap::{Arg, ArgAction, ArgMatches};
use fastgate_workspace::config::Config;

/// The run's reuse flags.
pub(super) fn args() -> [Arg; 3] {
    [
        Arg::new("cache")
            .long("cache")
            .action(ArgAction::SetTrue)
            .help("Reuse the last pass of each unchanged target, unless `[cache] reuse = false` [default]"),
        Arg::new("no-cache")
            .long("no-cache")
            .action(ArgAction::SetTrue)
            .conflicts_with("cache")
            .help("Run every target fresh, also an unchanged one, which otherwise answers from its last pass"),
        Arg::new("cache-shadow")
            .long("cache-shadow")
            .action(ArgAction::SetTrue)
            .conflicts_with("no-cache")
            .help("Run every target fresh, and record which ones a verified pass would have skipped and whether the fresh run agreed"),
    ]
}

/// Whether the run reuses nothing and records, for each target, what reuse would have done.
pub(super) fn shadow(m: &ArgMatches) -> bool {
    // `gate` has no such flag.
    matches!(m.try_get_one::<bool>("cache-shadow"), Ok(Some(true)))
}

/// Whether the run may reuse a pass, so one that reuses nothing opens no results store. A shadow run
/// always opens it, so every target gets its shadow record, even one that could never reuse, and
/// even where `[cache] reuse = false` turns reuse off.
pub(super) fn asked(m: &ArgMatches, config: &Config) -> bool {
    shadow(m) || !reuses_nothing(m, config)
}

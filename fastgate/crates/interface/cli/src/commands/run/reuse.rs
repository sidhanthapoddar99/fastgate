//! Whether a run reuses verified passes: it does unless `--no-cache` or `[cache] reuse = false` says
//! not to. `--cache` asks for nothing more, and stays so the scripts that pass it keep working.
//! `--cache-shadow` reuses nothing and records what reuse would have done. The hidden
//! `--reads-audit` makes the run a read audit for `fastgate check --reads`: it reuses nothing,
//! keeps nothing, and leaves what it found in the folder it names.

use crate::selection::reuses_nothing;
use clap::{Arg, ArgAction, ArgMatches};
use fastgate_workspace::config::Config;

/// The run's reuse flags.
pub(super) fn args() -> [Arg; 4] {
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
        Arg::new(AUDIT)
            .long(AUDIT)
            .value_name("FOLDER")
            .value_parser(clap::value_parser!(std::path::PathBuf))
            .conflicts_with_all(["no-cache", "cache-shadow"])
            .hide(true),
    ]
}

/// The flag `fastgate check --reads` starts its run with.
pub(in crate::commands) const AUDIT: &str = "reads-audit";

/// The folder a read audit leaves what it found in, when the run is one.
pub(in crate::commands) fn audit(m: &ArgMatches) -> Option<&std::path::Path> {
    let folder = m.try_get_one::<std::path::PathBuf>(AUDIT).ok().flatten();
    folder.map(std::path::PathBuf::as_path)
}

/// Whether the run looks at stored passes without answering from them: a shadow run or a read
/// audit.
pub(super) fn looks_only(m: &ArgMatches) -> bool {
    shadow(m) || audit(m).is_some()
}

/// Whether the run reuses nothing and records, for each target, what reuse would have done.
pub(super) fn shadow(m: &ArgMatches) -> bool {
    // `gate` has no such flag.
    matches!(m.try_get_one::<bool>("cache-shadow"), Ok(Some(true)))
}

/// Whether the run may reuse a pass, so one that reuses nothing opens no results store. A shadow run
/// always opens it, so every target gets its shadow record, even one that could never reuse, and
/// even where `[cache] reuse = false` turns reuse off. A read audit opens it to learn what each
/// target's key counts.
pub(super) fn asked(m: &ArgMatches, config: &Config) -> bool {
    looks_only(m) || !reuses_nothing(m, config)
}

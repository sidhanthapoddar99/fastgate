//! Whether a run reuses verified passes: a Rust target that declares its inputs does unless
//! `--no-cache` or `[cache] reuse = false` says not to, and every other target does when `--cache`
//! or a written `[cache] reuse` asks.
//! `--cache-shadow` reuses nothing and records what reuse would have done.

use crate::selection::reuses_nothing;
use clap::{Arg, ArgAction, ArgMatches};
use fastgate_run::verdict_cache::{Mode, every_runner};
use fastgate_workspace::config::{Loaded, RunKind};

/// The run's reuse flags.
pub(super) fn args() -> [Arg; 3] {
    [
        Arg::new("cache")
            .long("cache")
            .action(ArgAction::SetTrue)
            .help("Reuse verified passes of whole targets of every runner, unless `[cache] reuse = false`"),
        Arg::new("no-cache")
            .long("no-cache")
            .action(ArgAction::SetTrue)
            .conflicts_with("cache")
            .help("Run every target fresh, reusing no verified pass [default: Rust targets that declare their inputs reuse]"),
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

/// Which targets of `targets` may reuse a pass, or `None` when none may, so a run with nothing to
/// reuse opens no results store. A shadow run always opens it, so every target gets its shadow
/// record, even one that could never reuse, and even where `[cache] reuse = false` turns reuse off.
pub(super) fn mode(m: &ArgMatches, loaded: &Loaded, targets: &[String]) -> Option<Mode> {
    let config = &loaded.config;
    if reuses_nothing(m, config) && !shadow(m) {
        return None;
    }
    if m.get_flag("cache") || every_runner(loaded) {
        return Some(Mode::Every);
    }
    let rust = targets
        .iter()
        .filter_map(|name| config.runs.get(name))
        .any(|run| matches!(run.kind, RunKind::Rust(_)));
    (rust || shadow(m)).then_some(Mode::Rust)
}

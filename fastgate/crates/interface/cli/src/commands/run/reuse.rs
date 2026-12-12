//! Whether a run reuses verified passes: a Rust target does unless `--no-cache` says not to, and
//! a command target whose inputs are declared does when `--cache` asks. `--cache-shadow` reuses
//! nothing and records what reuse would have done.

use clap::{Arg, ArgAction, ArgMatches};
use fastgate_run::verdict_cache::Mode;
use fastgate_workspace::config::{Config, RunKind};

/// The run's reuse flags.
pub(super) fn args() -> [Arg; 3] {
    [
        Arg::new("cache")
            .long("cache")
            .action(ArgAction::SetTrue)
            .help("Also reuse verified passes for whole declared-input command targets"),
        Arg::new("no-cache")
            .long("no-cache")
            .action(ArgAction::SetTrue)
            .conflicts_with("cache")
            .help("Run every target fresh, reusing no verified pass [default: Rust targets reuse]"),
        Arg::new("cache-shadow")
            .long("cache-shadow")
            .action(ArgAction::SetTrue)
            .conflicts_with("no-cache")
            .help("Run every target fresh, and record which ones a verified pass would have skipped and whether the fresh run agreed"),
    ]
}

/// Whether the run reuses nothing and records, for each target, what reuse would have done.
pub(super) fn shadow(m: &ArgMatches) -> bool {
    m.get_flag("cache-shadow")
}

/// Which targets of `targets` may reuse a pass, or `None` when none may, so a run with nothing to
/// reuse opens no results store. A shadow run always opens it, so every target gets its shadow
/// record, even one that could never reuse.
pub(super) fn mode(m: &ArgMatches, config: &Config, targets: &[String]) -> Option<Mode> {
    if m.get_flag("no-cache") {
        return None;
    }
    if m.get_flag("cache") {
        return Some(Mode::Declared);
    }
    let rust = targets
        .iter()
        .filter_map(|name| config.runs.get(name))
        .any(|run| matches!(run.kind, RunKind::Rust(_)));
    (rust || shadow(m)).then_some(Mode::Rust)
}

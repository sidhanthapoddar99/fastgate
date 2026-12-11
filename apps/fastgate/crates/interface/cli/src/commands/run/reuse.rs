//! Whether a run reuses verified passes: a Rust target does unless `--no-cache` says not to, and
//! a command target whose inputs are declared does when `--cache` asks.

use clap::{Arg, ArgAction, ArgMatches};
use fastgate_run::verdict_cache::Mode;
use fastgate_workspace::config::{Config, RunKind};

/// The run's two reuse flags.
pub(super) fn args() -> [Arg; 2] {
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
    ]
}

/// Which targets of `targets` may reuse a pass, or `None` when none may, so a run with nothing to
/// reuse opens no results store.
pub(super) fn mode(m: &ArgMatches, config: &Config, targets: &[String]) -> Option<Mode> {
    if m.get_flag("no-cache") {
        return None;
    }
    if m.get_flag("cache") {
        return Some(Mode::Declared);
    }
    targets
        .iter()
        .filter_map(|name| config.runs.get(name))
        .any(|run| matches!(run.kind, RunKind::Rust(_)))
        .then_some(Mode::Rust)
}

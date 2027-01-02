//! Whether the first failure stops what is left, asked the same way by a run and by a gate.

use clap::{Arg, ArgAction, ArgMatches};
use fastgate_workspace::config::Config;

const ARG: &str = "no-fail-fast";

pub(in crate::commands) fn arg(help: &'static str) -> Arg {
    Arg::new(ARG)
        .long(ARG)
        .action(ArgAction::SetTrue)
        .help(help)
}

/// Whether the command line asks to go on after a failure.
pub(in crate::commands) fn off(args: &ArgMatches) -> bool {
    args.get_flag(ARG)
}

/// Whether the first failure stops the rest: as the project sets it, unless the command line asks
/// to go on.
pub(in crate::commands) fn on(args: &ArgMatches, config: &Config) -> bool {
    config.fail_fast && !off(args)
}

/// The flag as a child is given it, when the command line has it.
pub(super) fn given(args: &ArgMatches) -> Option<String> {
    off(args).then(|| format!("--{ARG}"))
}

//! Remove inherited session state before either the coordinator or a child can observe it.

use crate::frame::spec::Failure;
use fastgate_config::{Config, Loaded, session_environment};
use fastgate_diag::{Diagnostic, codes::run::CANNOT_START};
use std::{os::unix::process::CommandExt, process::Command};

pub(crate) fn load(args: &clap::ArgMatches) -> Result<Loaded, Failure> {
    let loaded = crate::selection::load(args)?;
    enter(&loaded.config)?;
    Ok(loaded)
}

fn enter(config: &Config) -> Result<(), Failure> {
    let names: Vec<_> = std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| session_environment::strips(name, &config.strip_session_env))
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    // Restart the same executable with the same PID, arguments and descriptors. This runs before
    // admission so tool probes, cache lookup, prepare steps and cold/bypass runs see the same env.
    let mut args = std::env::args_os();
    let mut command = Command::new("/proc/self/exe");
    command.arg0(args.next().unwrap_or_default()).args(args);
    for name in names {
        command.env_remove(name);
    }
    // A gate that entered a `--git` worktree restarts in it, and must not resolve the name again.
    crate::commands::gate::carry(&mut command);
    let why = command.exec();
    Err(Diagnostic::error(
        &CANNOT_START,
        format!("could not start with the test environment ({why})"),
    )
    .into())
}

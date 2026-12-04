//! Remove inherited session state before either the coordinator or a child can observe it.

use crate::frame::spec::Failure;
#[cfg(target_os = "linux")]
use fastgate_diag::{Diagnostic, codes::run::CANNOT_START};
use fastgate_workspace::config::Loaded;
#[cfg(target_os = "linux")]
use fastgate_workspace::config::{Config, session_environment};

pub(crate) fn load(args: &clap::ArgMatches) -> Result<Loaded, Failure> {
    let loaded = crate::selection::load(args)?;
    #[cfg(target_os = "linux")]
    enter(&loaded.config)?;
    Ok(loaded)
}

#[cfg(target_os = "linux")]
fn enter(config: &Config) -> Result<(), Failure> {
    let names: Vec<_> = std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| session_environment::strips(name, &config.strip_session_env))
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    // Restart the same executable with the same PID, arguments and descriptors. This runs before
    // admission so tool probes, prepare steps and runners share the same environment.
    let why = fastgate_exec::launch::replace_current(|command| {
        // Pass the resolved worktree before the arguments the gate will replay.
        command
            .args(crate::commands::gate::handoff_args())
            .args(crate::commands::gate::replay_args());
        for name in names {
            command.env_remove(name);
        }
    });
    Err(Diagnostic::error(
        &CANNOT_START,
        format!("could not start with the test environment ({why})"),
    )
    .into())
}

//! `--git <name>`: gate one of this repository's worktrees as if from inside it.
//!
//! The first process resolves the name once and moves into the worktree before it reads the
//! config, so the config, the checkout's lock and its selection are the worktree's own. Every
//! process that runs this command line again, its restart without the session's variables and each
//! gate worker, starts in that folder and is handed the resolved path. None resolves again, because
//! a relative name means another folder once inside the worktree; each checks its folder instead.

mod handed;
mod missing;

use crate::frame::spec::Failure;
use clap::ArgMatches;
use fastgate_workspace::git::Target;

pub(crate) use handed::{
    display_handoff_args, display_term, handoff_args, pinned_rust, replay_args, rust_handoff_args,
    started_by, starter_handoff_args,
};

/// Resolves `--git`, once per gate, and enters the worktree it names. A gate worker never
/// resolves: it takes the worktree its supervisor resolved, or refuses.
pub(super) fn enter(args: &ArgMatches, worker: bool) -> Result<(), Failure> {
    let Some(name) = args.get_one::<String>("git") else {
        return Ok(());
    };
    if let Some(path) = handed::inherited(worker)? {
        handed::check_folder(&path)?;
        handed::keep(&path);
        return Ok(());
    }
    let from = handed::current_dir()?;
    match Target::resolve(&from, name)? {
        Target::Worktree(path) => {
            std::env::set_current_dir(&path).map_err(|error| {
                super::supervisor::fault(format!(
                    "the gate could not enter the worktree {} ({error})",
                    path.display()
                ))
            })?;
            handed::keep(&path);
            Ok(())
        }
        target => Err(missing::diagnostic(args, name, &target, &from)),
    }
}

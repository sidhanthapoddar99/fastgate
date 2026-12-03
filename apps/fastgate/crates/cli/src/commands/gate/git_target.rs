//! `--git <name>`: gate one of this repository's worktrees as if from inside it, or answer a branch
//! or a commit from stored passes alone.
//!
//! The first process resolves the name once and moves into the worktree before it reads the
//! config, so the config, the checkout's lock and its selection are the worktree's own. Every
//! process that runs this command line again, its restart without the session's variables and each
//! lane worker, starts in that folder and is handed the resolved path. None resolves again, because
//! a relative name means another folder once inside the worktree; each checks its folder instead.

mod handed;
mod stored;

use crate::frame::spec::Failure;
use clap::ArgMatches;
use fastgate_git::Target;

pub(crate) use handed::{handoff_args, replay_args};
pub(super) use stored::Unanswered;

/// Where the gate runs.
pub(super) enum Place {
    /// In this process's folder: there was no `--git`, or it named a worktree this process now
    /// runs in.
    Here,
    /// Nowhere: a branch or a commit, which has no checkout and is answered from the store alone.
    Stored(Unanswered),
}

/// Resolves `--git`, once per gate, and enters the worktree it names. A lane worker never
/// resolves: it takes the worktree its supervisor resolved, or refuses.
pub(super) fn enter(args: &ArgMatches, worker: bool) -> Result<Place, Failure> {
    let Some(name) = args.get_one::<String>("git") else {
        return Ok(Place::Here);
    };
    if let Some(path) = handed::inherited(worker)? {
        handed::check_folder(&path)?;
        handed::keep(&path);
        return Ok(Place::Here);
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
            Ok(Place::Here)
        }
        target => Unanswered::new(args, name, &target, &from).map(Place::Stored),
    }
}

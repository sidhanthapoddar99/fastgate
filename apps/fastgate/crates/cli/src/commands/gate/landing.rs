//! The clean, post-merge checkout required for landing reuse.

use super::{plan::Inputs, supervisor::fault};
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fastgate_git::{Repo, Target};

pub(super) fn checkout(
    args: &ArgMatches,
    repo: &Repo,
    landing: bool,
) -> Result<Option<String>, Failure> {
    if !args.get_flag("landing-reuse") {
        return Ok(None);
    }
    if !landing {
        return Err(fault("landing reuse requires CTL_MERGE=1"));
    }
    let head = repo
        .head()?
        .ok_or_else(|| fault("landing reuse requires a committed checkout"))?;
    clean(repo, &head)?;
    Ok(Some(head))
}

pub(super) fn clean(repo: &Repo, head: &str) -> Result<(), Failure> {
    if !repo.clean_at(head, |path| !fastgate_observe::forbidden(path))? {
        return Err(fault(
            "landing reuse requires a clean checkout at its gated commit",
        ));
    }
    Ok(())
}

/// The named base must already be part of HEAD. A merge base further back cannot
/// stand in for the exact default-branch commit the caller intends to land on.
pub(super) fn base(args: &ArgMatches, inputs: &Inputs) -> Result<(), Failure> {
    let delta = args
        .get_one::<String>("delta")
        .expect("--landing-reuse requires --delta");
    let requested = Target::resolve(&inputs.repo.top, &format!("commit:{delta}"))?;
    if !matches!(requested, Target::Commit(id) if Some(id.as_str()) == inputs.base()) {
        return Err(fault(
            "landing reuse requires the exact merged base in this checkout",
        ));
    }
    Ok(())
}

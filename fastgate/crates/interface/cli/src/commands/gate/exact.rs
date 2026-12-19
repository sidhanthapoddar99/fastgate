//! `--exact <commit>`: check that a checkout is exactly one commit, with nothing else in it, at the
//! start of the gate and at its end.
//!
//! A caller that lands what the gate passed, such as `fastgate merge`, needs the gate to have
//! checked that commit's tree. The supervisor checks once it holds the checkout's lock, before it
//! selects, and again after the last rung, and the report names the commit only when both checks
//! held. These are two checks, not a watch: a file rewritten during the run and put back before
//! the last rung ends is not seen. The lock keeps fastgate's own runs out, and a test that
//! rewrites its own inputs and restores them is outside what a gate can judge.

use super::supervisor::fault;
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fastgate_workspace::git::Repo;

/// The flag's name.
pub(super) const ARG: &str = "exact";

/// How many changed paths a refusal names.
const SHOWN: usize = 6;

/// Refuses unless the checkout is exactly the commit `--exact` names. Without the flag it allows
/// any checkout.
pub(super) fn check(args: &ArgMatches, repo: &Repo) -> Result<(), Failure> {
    match args.get_one::<String>(ARG) {
        Some(commit) => holds(repo, commit).map_err(|why| {
            fault(format!(
                "`--exact {commit}`: {why}, so the gate would not check that commit alone"
            ))
        }),
        None => Ok(()),
    }
}

/// After the last rung: the commit `--exact` named, once the checkout is still exactly it. A
/// checkout that changed during the gate is an error, because its rungs may not have checked
/// that commit.
pub(super) fn confirm(args: &ArgMatches, repo: &Repo) -> Result<Option<String>, Failure> {
    let Some(commit) = args.get_one::<String>(ARG) else {
        return Ok(None);
    };
    holds(repo, commit).map_err(|why| {
        fault(format!(
            "`--exact {commit}`: after the gate ran, {why}, so the rungs may not have checked that commit"
        ))
    })?;
    Ok(Some(commit.clone()))
}

/// Whether HEAD is `commit` and the index and files match it: no change to a tracked file, no
/// untracked file that Git does not ignore, no moved submodule, and no index flag that could hide
/// an edit. The comparison reads a copy of the index, so it never writes the checkout's own.
fn holds(repo: &Repo, commit: &str) -> Result<(), String> {
    let head = repo.head().map_err(|why| why.to_string())?;
    if head.as_deref() != Some(commit) {
        let at = head.as_deref().unwrap_or("no commit");
        return Err(format!("the checkout is at {at}"));
    }
    let changed = repo
        .changed_since(commit, |_| false)
        .map_err(|why| why.to_string())?;
    if let Some(hidden) = changed.hidden {
        return Err(format!(
            "the checkout cannot be checked as clean: {}",
            hidden.describe()
        ));
    }
    let mut paths = changed.paths;
    paths.extend(changed.outside);
    if paths.is_empty() {
        return Ok(());
    }
    let more = paths.len().saturating_sub(SHOWN);
    let more = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    paths.truncate(SHOWN);
    Err(format!(
        "the checkout has uncommitted or untracked files: {}{more}",
        paths.join(", ")
    ))
}

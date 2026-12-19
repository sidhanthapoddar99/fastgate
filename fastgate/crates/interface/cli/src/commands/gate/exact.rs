//! `--exact <commit>`: gate a checkout only while it is exactly one commit, with nothing else in it.
//!
//! A caller that lands what the gate passed, such as `fastgate merge`, needs the gate to have
//! checked that commit's tree and no other. Both the supervisor and its worker check, and the
//! worker's binding, which holds HEAD and every changed file, keeps the checkout as it was for the
//! rest of the run.

use super::supervisor::fault;
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fastgate_workspace::git::Repo;

/// The flag's name.
pub(super) const ARG: &str = "exact";

/// How many uncommitted paths a refusal names.
const SHOWN: usize = 6;

/// Refuses unless HEAD is the commit `--exact` names and the checkout has no uncommitted or
/// untracked file that Git does not ignore. Without the flag it allows any checkout.
pub(super) fn check(args: &ArgMatches, repo: &Repo) -> Result<(), Failure> {
    let Some(commit) = args.get_one::<String>(ARG) else {
        return Ok(());
    };
    let head = repo.head()?;
    if head.as_deref() != Some(commit.as_str()) {
        let at = head.as_deref().unwrap_or("no commit");
        return Err(fault(format!(
            "`--exact {commit}`: the checkout is at {at}, so the gate would not check that commit"
        )));
    }
    let listed = repo.uncommitted()?.paths();
    let paths = listed.ok_or_else(|| fault("git could not list the uncommitted files"))?;
    if paths.is_empty() {
        return Ok(());
    }
    let named: Vec<_> = paths
        .iter()
        .take(SHOWN)
        .map(|path| {
            path.strip_prefix(&repo.top)
                .unwrap_or(path)
                .display()
                .to_string()
        })
        .collect();
    let more = paths.len().saturating_sub(SHOWN);
    let more = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    Err(fault(format!(
        "`--exact {commit}`: the checkout has uncommitted or untracked files, so the gate would not check that commit alone: {}{more}; commit or remove them",
        named.join(", ")
    )))
}

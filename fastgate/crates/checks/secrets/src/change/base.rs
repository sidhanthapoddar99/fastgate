//! The comparison point for the files on disk and for the commits on this branch.

use crate::{Base, Unknown};
use fastgate_workspace::git::{Repo, run_git};

pub(super) struct Range {
    pub(super) name: Option<String>,
    pub(super) since: Option<String>,
    pub(super) history: Option<String>,
}

impl Range {
    pub(super) fn diffs(&self) -> Vec<Vec<&str>> {
        match self.since.as_deref() {
            Some(base) => vec![vec!["diff", base]],
            // Before the first commit there is no HEAD for a combined diff.
            None => vec![vec!["diff", "--cached"], vec!["diff"]],
        }
    }
}

pub(super) fn resolve(repo: &Repo, base: Base<'_>) -> Result<Range, Unknown> {
    let name = match base {
        Base::Named(name) => Some(name.to_owned()),
        Base::Landing(into) => landing(repo, into).map_err(|_| Unknown::git())?,
    };
    let head = repo.head().map_err(|_| Unknown::git())?;
    let Some(reference) = &name else {
        return Ok(Range {
            name,
            since: head,
            history: None,
        });
    };
    let since = repo.merge_base(reference).map_err(|_| Unknown {
        why: "Git could not find the common commit with the base.".into(),
        way_out: "Choose a branch or commit available here with `--base`.".into(),
    })?;
    let history = head
        .filter(|head| head != &since)
        .map(|head| format!("{since}..{head}"));
    Ok(Range {
        name,
        since: Some(since),
        history,
    })
}

fn landing(repo: &Repo, into: Option<&str>) -> fastgate_diag::Result<Option<String>> {
    let branch = match into {
        Some(into) => into.to_owned(),
        None => {
            let args = ["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"];
            let answer = run_git(&repo.top, &args, &[1, 128])?;
            let target = String::from_utf8_lossy(&answer.stdout);
            let Some(name) = target.trim_end().strip_prefix("refs/remotes/origin/") else {
                return Ok(None);
            };
            name.to_owned()
        }
    };
    let remote = format!("origin/{branch}");
    let reference = format!("refs/remotes/{remote}");
    let args = ["show-ref", "--verify", "--quiet", &reference];
    let exists = run_git(&repo.top, &args, &[1])?.code == Some(0);
    Ok(Some(if exists { remote } else { branch }))
}

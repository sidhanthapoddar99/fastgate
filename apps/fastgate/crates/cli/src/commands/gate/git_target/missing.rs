//! Explain why a named branch or commit needs an existing checkout to run its gate.

use crate::commands::load_args;
use crate::frame::spec::Failure;
use crate::frame::usage_error::quote;
use clap::ArgMatches;
use fastgate_diag::{Diagnostic, codes::git as code};
use fastgate_workspace::git::{Target, Worktree};
use std::path::Path;

pub(super) fn diagnostic(args: &ArgMatches, name: &str, target: &Target, from: &Path) -> Failure {
    let what = describe(target);
    let selection = selection(args);
    let cause = format!(
        "`--git {name}` names {what}, which has no checked-out files for {}",
        selection[0],
    );
    let diagnostic = Diagnostic::error(&code::NEEDS_A_WORKTREE, cause);
    next(diagnostic, args, target, from, selection).into()
}

fn describe(target: &Target) -> String {
    match target {
        Target::Branch { reference, commit } => format!("the branch {reference} at {commit}"),
        Target::Commit(id) => format!("the commit {id}"),
        Target::Worktree(path) => format!("the worktree {}", path.display()),
    }
}

/// The command that answers the same selection: a gate of the worktree that has the code checked
/// out, when one has, or the worktree list.
fn next(
    diagnostic: Diagnostic,
    args: &ArgMatches,
    target: &Target,
    from: &Path,
    selection: Vec<String>,
) -> Diagnostic {
    let listed = Worktree::list(from).unwrap_or_default();
    let holder = listed
        .iter()
        .filter(|worktree| holds(worktree, target))
        .find_map(|worktree| worktree.path.to_str());
    let Some(path) = holder else {
        return diagnostic.note(
            "check the code out with `git worktree add`, then gate that worktree with `--git`",
        );
    };
    let mut words = vec![
        "fastgate gate --git".to_owned(),
        quote(&format!("worktree:{path}")),
    ];
    words.extend(selection.iter().map(|word| quote(word)));
    words.extend(
        load_args::given(args)
            .iter()
            .map(|word| quote(&word.to_string_lossy())),
    );
    diagnostic
        .next(words.join(" "))
        .note("that worktree is gated with its files as they are now, uncommitted changes included")
}

fn holds(worktree: &Worktree, target: &Target) -> bool {
    match target {
        Target::Branch { reference, .. } => worktree.branch.as_deref() == Some(reference),
        Target::Commit(id) => worktree.head.as_deref() == Some(id),
        Target::Worktree(_) => false,
    }
}

fn selection(args: &ArgMatches) -> Vec<String> {
    for flag in ["delta", "delta-git"] {
        if let Some(base) = args.get_one::<String>(flag) {
            return vec![format!("--{flag}"), base.clone()];
        }
    }
    if let Some(targets) = args.get_many::<String>("test-target") {
        return targets
            .flat_map(|name| ["--test-target".to_owned(), name.clone()])
            .collect();
    }
    let flag = ["all", "test-all"]
        .into_iter()
        .find(|flag| args.get_flag(flag))
        .unwrap_or("changed");
    vec![format!("--{flag}")]
}

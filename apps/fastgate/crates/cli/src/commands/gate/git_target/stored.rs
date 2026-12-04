//! Explain why a named branch or commit needs an existing checkout to run its gate.

use crate::commands::load_args;
use crate::frame::spec::Failure;
use crate::frame::usage_error::quote;
use clap::ArgMatches;
use fastgate_diag::{Diagnostic, codes::git as code};
use fastgate_git::{Target, Worktree};
use std::path::Path;

/// Why the gate could not run in the requested location.
pub(in crate::commands::gate) struct Unanswered {
    pub(in crate::commands::gate) why: String,
    pub(in crate::commands::gate) diagnostic: Diagnostic,
}

impl Unanswered {
    pub(super) fn new(
        args: &ArgMatches,
        name: &str,
        target: &Target,
        from: &Path,
    ) -> Result<Self, Failure> {
        let what = describe(target);
        if let Some(flag) = needs_files(args) {
            let cause = format!("`--git {name}` names {what}, which has no files for {flag}");
            return Err(Diagnostic::error(&code::NEEDS_A_WORKTREE, cause).into());
        }
        let cause = format!("`--git {name}` names {what}, which has no checked-out files");
        let diagnostic = Diagnostic::error(&code::NO_STORED_ANSWER, cause)
            .note("use a worktree path to run these checks");
        Ok(Self {
            why: format!("no checked-out files for {what}"),
            diagnostic: next(diagnostic, args, target, from),
        })
    }
}

fn describe(target: &Target) -> String {
    match target {
        Target::Branch { reference, commit } => format!("the branch {reference} at {commit}"),
        Target::Commit(id) => format!("the commit {id}"),
        Target::Worktree(path) => format!("the worktree {}", path.display()),
    }
}

/// The selection flag that runs units on a worktree's files: `--delta-git`, `--no-cache`, or
/// `--changed`, which is also the gate's default. `--all` and `--delta` need none.
fn needs_files(args: &ArgMatches) -> Option<&'static str> {
    if args.contains_id("delta-git") {
        Some("--delta-git")
    } else if args.get_flag("no-cache") {
        Some("--no-cache")
    } else if args.get_flag("all") || args.contains_id("delta") {
        None
    } else if args.get_flag("changed") {
        Some("--changed")
    } else {
        Some("--changed, the gate's default selection")
    }
}

/// The command that answers the same selection: a gate of the worktree that has the code checked
/// out, when one has, or the worktree list.
fn next(diagnostic: Diagnostic, args: &ArgMatches, target: &Target, from: &Path) -> Diagnostic {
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
    words.extend(selection(args).iter().map(|word| quote(word)));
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

/// `--all` or `--delta <base>`, and the load arguments as they were given.
fn selection(args: &ArgMatches) -> Vec<String> {
    let mut words = match args.get_one::<String>("delta") {
        Some(base) => vec!["--delta".to_owned(), base.clone()],
        None => vec!["--all".to_owned()],
    };
    words.extend(load_args::given(args));
    words
}

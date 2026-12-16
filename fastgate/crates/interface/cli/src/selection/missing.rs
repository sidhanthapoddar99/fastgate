//! What a command says in a project that has no config yet.

use fastgate_diag::{Diagnostic, codes};
use fastgate_workspace::config::{Find, LoadOptions};
use fastgate_workspace::git::Repo;
use fastgate_workspace::init;
use std::path::Path;

pub(crate) const ELSEWHERE: &str = "for a project in another folder, add `--dir <folder>`, or \
                         `--worktree <name>` for a worktree of this repository";

/// `faults`, with the projects found here when they say that no config was found. Nothing runs on
/// this guess: two versions could guess differently, and two worktrees would both look green.
pub(crate) fn name_projects(options: &LoadOptions, mut faults: Vec<Diagnostic>) -> Vec<Diagnostic> {
    if let Find::Upward(start) = &options.find {
        let missing = |fault: &&mut Diagnostic| fault.code.id == codes::config::NOT_FOUND.id;
        for fault in faults.iter_mut().filter(missing) {
            fault.notes.push(ELSEWHERE.into());
            if let Some(notes) = notes(start) {
                fault.notes.extend(notes);
                fault.next = Some("fastgate init".into());
            }
        }
    }
    faults
}

pub(crate) fn notes(start: &Path) -> Option<[String; 2]> {
    let root = Repo::open(start).ok()?.top;
    let found = init::scan(&root, &Repo::open(&root).ok()?.files().ok()?);
    let names: Vec<_> = found
        .targets
        .iter()
        .map(|one| format!("{} ({})", one.name, one.source))
        .collect();
    let more = if names.len() > 8 { ", and more" } else { "" };
    (!names.is_empty()).then(|| {
        [
            format!(
                "found here: {}{more}",
                names[..names.len().min(8)].join(", ")
            ),
            format!(
                "`fastgate init` in {} writes the config; add `--print` to look first",
                root.display()
            ),
        ]
    })
}

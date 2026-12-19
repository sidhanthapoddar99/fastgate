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
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::config::LOCAL_CHANGES_GATE;
use fastgate_workspace::config::load::{LayerKind, Loaded};
use fastgate_workspace::config::tree::Node;
use fastgate_workspace::git::{Repo, run_git};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The flag's name.
pub(super) const ARG: &str = "exact";

/// How many changed paths a refusal names.
const SHOWN: usize = 6;

/// How many links a config path may pass through, as the system allows.
const HOPS: usize = 40;

/// Refuses unless the checkout is exactly the commit `--exact` names, and the commit holds the
/// config that defines its gate. Without the flag it allows any checkout.
pub(super) fn check(args: &ArgMatches, repo: &Repo, loaded: &Loaded) -> Result<(), Failure> {
    match args.get_one::<String>(ARG) {
        Some(commit) => holds(repo, commit)
            .and_then(|()| defined_by(repo, commit, loaded))
            .map_err(|why| {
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

/// Refuses a gate whose definition the commit does not hold: the project file, each link it
/// passes through and the file it reaches, and every included or extra file that set something.
/// A clean checkout still holds ignored files, and a fresh checkout of the commit would not. The
/// machine's own settings, the global and local files, are the machine's, not the commit's.
fn defined_by(repo: &Repo, commit: &str, loaded: &Loaded) -> Result<(), String> {
    let top = real_folder(&repo.top)?;
    let mut files = vec![loaded.file.clone()];
    let defines = |kind: &LayerKind| {
        matches!(
            kind,
            LayerKind::Project | LayerKind::Include | LayerKind::Extra
        )
    };
    files.extend(
        loaded
            .layers
            .iter()
            .filter(|layer| defines(&layer.kind))
            .filter_map(|layer| layer.file.clone()),
    );
    let mut wanted = BTreeSet::new();
    for file in files {
        chain(&top, &file, &mut wanted)?;
    }
    let mut args = vec!["ls-tree", "-z", "--full-tree", "--name-only", commit, "--"];
    args.extend(wanted.iter().map(String::as_str));
    let listed = run_git(&repo.top, &args, &[])
        .map_err(|why| why.to_string())?
        .stdout;
    let held: BTreeSet<&[u8]> = listed.split(|byte| *byte == 0).collect();
    let missing: Vec<&str> = wanted
        .iter()
        .map(String::as_str)
        .filter(|path| !held.contains(path.as_bytes()))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(format!(
        "the gate reads {} from the checkout, which the commit does not track",
        missing.join(", ")
    ))
}

/// Adds `file`, and each link it passes through to the file it reaches, as paths from `top`.
fn chain(top: &Path, file: &Path, wanted: &mut BTreeSet<String>) -> Result<(), String> {
    let mut at = file.to_owned();
    for _ in 0..HOPS {
        let named = match (at.parent(), at.file_name()) {
            (Some(folder), Some(name)) => real_folder(folder)?.join(name),
            _ => return Err(format!("{} is not a file", at.display())),
        };
        let from_top = named
            .strip_prefix(top)
            .ok()
            .and_then(Path::to_str)
            .ok_or_else(|| {
                format!(
                    "the config file {} is outside the checkout {}",
                    named.display(),
                    top.display()
                )
            })?;
        wanted.insert(from_top.replace(std::path::MAIN_SEPARATOR, "/"));
        let meta = std::fs::symlink_metadata(&named)
            .map_err(|why| format!("{} could not be read ({why})", named.display()))?;
        if !meta.file_type().is_symlink() {
            return Ok(());
        }
        let target = std::fs::read_link(&named)
            .map_err(|why| format!("{} could not be read ({why})", named.display()))?;
        at = named
            .parent()
            .map_or(target.clone(), |folder| folder.join(&target));
    }
    Err(format!(
        "{} passes through more than {HOPS} links",
        file.display()
    ))
}

fn real_folder(folder: &Path) -> Result<PathBuf, String> {
    std::fs::canonicalize(folder)
        .map_err(|why| format!("{} could not be read ({why})", folder.display()))
}

/// With `--exact`, a warning that names what the machine's local files define or change in the
/// gate: each target, each boundary and the gate's settings. Those files are not the commit's,
/// so a fresh checkout of it would gate differently; that is rare and allowed, and said.
pub(super) fn local_changes(args: &ArgMatches, loaded: &Loaded) -> Option<Diagnostic> {
    let commit = args.get_one::<String>(ARG)?;
    let mut named = BTreeSet::new();
    for layer in loaded
        .layers
        .iter()
        .filter(|layer| layer.kind == LayerKind::Local)
    {
        for (table, what) in [("target", "target"), ("boundary", "boundary")] {
            let keys = layer.tree.at(&[table]).and_then(Node::table);
            named.extend(
                keys.into_iter()
                    .flat_map(|t| t.entries.keys())
                    .map(|name| format!("{what} `{name}`")),
            );
        }
        if layer.tree.at(&["gate"]).is_some() {
            named.insert("the `[gate]` settings".to_owned());
        }
    }
    if named.is_empty() {
        return None;
    }
    let named: Vec<String> = named.into_iter().collect();
    Some(Diagnostic::warning(
        &LOCAL_CHANGES_GATE,
        format!(
            "this machine's local config changes {}, which {commit} does not hold, so a fresh checkout of it would gate differently",
            named.join(", ")
        ),
    ))
}

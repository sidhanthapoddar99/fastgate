//! The old files: where they lie, whether Git keeps them, and how they go.

use super::super::NewForm;
use super::refused;
use crate::config::load::{EXTRA_FILE, Find, LOCAL_FILE};
use crate::config::migrate::project::remove as delete;
use crate::git::{Ran, run_git};
use fastgate_base::config_files::{OLD_ASIDE, OLD_MAIN, PROJECT};
use fastgate_diag::{Diagnostic, codes};
use std::path::{Path, PathBuf};

/// The main folder of the nearest old config, or `None` when the project has none.
pub fn old_root(find: &Find) -> Result<Option<PathBuf>, Vec<Diagnostic>> {
    let unreadable = |path: &Path, why: &std::io::Error| {
        vec![Diagnostic::io(
            &codes::config::UNREADABLE,
            path,
            "found",
            why,
        )]
    };
    let start = match find {
        Find::File(file) => {
            let file = std::path::absolute(file).map_err(|e| unreadable(file, &e))?;
            if !file.is_file() {
                let why = format!("{} is not a file", file.display());
                let missing = Diagnostic::error(&codes::config::NOT_FOUND, why);
                return Err(vec![missing.next("fastgate config migrate")]);
            }
            let root = match file.ends_with(PROJECT) {
                true => file.parent().and_then(Path::parent),
                false => file.parent(),
            };
            let old = root.filter(|root| root.join(OLD_MAIN).is_file());
            return Ok(old.map(Path::to_owned));
        }
        Find::Upward(start) => std::path::absolute(start).map_err(|e| unreadable(start, &e))?,
    };
    for folder in start.ancestors() {
        if folder.join(OLD_MAIN).is_file() {
            return Ok(Some(folder.to_owned()));
        }
        if folder.join(".git").exists() {
            break;
        }
    }
    Ok(None)
}

/// The files of the old form in `root` that can be known by their names, from the main folder.
pub fn leftovers(root: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = [OLD_MAIN, LOCAL_FILE, EXTRA_FILE]
        .into_iter()
        .chain([".fastgate/reads.toml", ".fastgate/skip.toml"])
        .map(PathBuf::from)
        .collect();
    for folder in [".fastgate/boundaries", ".fastgate/local"] {
        let entries = std::fs::read_dir(root.join(folder))
            .into_iter()
            .flatten()
            .flatten();
        let names = entries.map(|entry| Path::new(folder).join(entry.file_name()));
        all.extend(names.filter(|file| file.extension().is_some_and(|ending| ending == "toml")));
    }
    all.retain(|file| root.join(file).is_file());
    all.sort();
    all
}

/// Whether the commit that is checked out holds each of these files as it lies on the disk. Else
/// the ones that it does not.
pub(super) fn committed(root: &Path, files: &[PathBuf]) -> Result<(), Vec<PathBuf>> {
    if files.is_empty() {
        return Ok(());
    }
    let open = files.iter().filter(|file| {
        let name = file.to_string_lossy().replace('\\', "/");
        let known = run_git(root, &["ls-files", "--error-unmatch", "--", &name], &[1]);
        let same = run_git(root, &["diff", "--quiet", "HEAD", "--", &name], &[1]);
        let yes = |ran: fastgate_diag::Result<Ran>| ran.is_ok_and(|ran| ran.code == Some(0));
        !(yes(known) && yes(same))
    });
    let open: Vec<PathBuf> = open.cloned().collect();
    if open.is_empty() { Ok(()) } else { Err(open) }
}

/// Deletes the old files, `fastgate.toml` last: while it is there, the step can be done again.
pub(super) fn remove(root: &Path, form: &NewForm) -> Result<Vec<PathBuf>, Vec<Diagnostic>> {
    let there = |file: &&PathBuf| root.join(file).is_file();
    let mut files: Vec<PathBuf> = form.old.iter().filter(there).cloned().collect();
    files.sort_by_key(|file| file == Path::new(OLD_MAIN));
    if let Err(open) = committed(root, &files) {
        let named = |file: &PathBuf| {
            let why = format!(
                "{} is not committed, so Git could not bring it back",
                file.display()
            );
            refused(file, why)
        };
        return Err(open.iter().map(named).collect());
    }
    // Git does not hold a person's own files, so they stay under a name that no fastgate reads.
    for file in &form.own {
        let (old, aside) = (
            root.join(file),
            root.join(format!("{}.old", file.display())),
        );
        std::fs::rename(&old, aside).map_err(|e| {
            vec![Diagnostic::io(
                &codes::config::UNREADABLE,
                &old,
                "renamed",
                &e,
            )]
        })?;
    }
    for file in &files {
        delete(&root.join(file))?;
    }
    // An empty folder of the old form says nothing more. One with files in it stays.
    let _ = std::fs::remove_dir(root.join(crate::config::keys::resource::SCRIPTS));
    files.extend(form.own.iter().cloned());
    Ok(files)
}

/// The old settings of the computer get a name that no fastgate reads.
pub(super) fn set_aside(home: &Path) -> Result<(), Vec<Diagnostic>> {
    let (old, aside) = (home.join(OLD_MAIN), home.join(OLD_ASIDE));
    std::fs::rename(&old, aside).map_err(|e| {
        vec![Diagnostic::io(
            &codes::config::UNREADABLE,
            &old,
            "renamed",
            &e,
        )]
    })
}

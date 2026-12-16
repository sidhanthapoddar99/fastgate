//! fastgate's notes of Cargo build folders, which a run keeps in its home and never in the project,
//! and the names of fastgate's own that a run may leave in a project.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// The note `name` of the kind `kind` in the home `home`, of whichever build folder holds one.
pub(crate) fn note(home: &Path, kind: &str, name: &str) -> Option<PathBuf> {
    notes(home, kind)
        .into_iter()
        .map(|folder| folder.join(name))
        .find(|path| path.exists())
}

/// The folders of the notes of the kind `kind` in the home `home`, one for each build folder.
pub(crate) fn notes(home: &Path, kind: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for share in walk(home)
        .into_iter()
        .filter(|path| path.ends_with("builds"))
    {
        for build in fs::read_dir(&share).into_iter().flatten().flatten() {
            let folder = build.path().join(kind);
            if folder.is_dir() {
                found.push(folder);
            }
        }
    }
    found
}

/// The token a note was written under: its first line.
pub(crate) fn token(note: &Path) -> String {
    let text = fs::read_to_string(note).expect("a note");
    text.lines().next().expect("a token").to_owned()
}

/// Every path below `root` whose name begins with `.fastgate`, relative to it, but for those inside
/// the folders `skipped` and below `.git`.
pub(crate) fn own_names(root: &Path, skipped: &[&str]) -> BTreeSet<String> {
    let names = walk(root).into_iter().filter_map(|path| {
        let relative = path.strip_prefix(root).ok()?.to_str()?.to_owned();
        let name = path.file_name()?.to_str()?;
        let skip = |folder: &&str| relative.starts_with(&format!("{folder}/"));
        let left_out = relative.starts_with(".git/") || skipped.iter().any(skip);
        (name.starts_with(".fastgate") && !left_out).then_some(relative)
    });
    names.collect()
}

fn walk(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut next = vec![root.to_owned()];
    while let Some(folder) = next.pop() {
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                next.push(path.clone());
            }
            found.push(path);
        }
    }
    found
}

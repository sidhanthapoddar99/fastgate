//! The folder `.fastgate/boundaries/`: one listing of it and one of each boundary's folder, so a
//! file that nothing reads is found without a walk. A project without the folder pays one failed
//! open.

use super::{Declared, FILE_NAME, FOLDER, at_key, build, declared, refusal};
use crate::config::load::layers::{Found, read_regular};
use crate::config::load::{ConfigFile, Layer};
use crate::config::tree::join_key;
use fastgate_diag::{Diagnostic, Location, codes};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// Reads every boundary's settings file the project's files point at, as a layer of its own after
/// them, and refuses every pointer, file or folder that does not agree.
pub(in crate::config::load) fn apply(root: &Path, layers: &mut Vec<Layer>, found: &mut Found) {
    let declared = declared(layers, found);
    let files = list(root, &declared, found);
    for (name, said) in &declared {
        if files.contains_key(name) {
            continue;
        }
        for (key, pointer) in &said.pointers {
            let at = join_key(&join_key("boundary", name), key);
            let why = format!(
                "`{at}` says `\"{}\"`, but `{FOLDER}/{name}/{FILE_NAME}` does not exist",
                pointer.word
            );
            found.faults.push(at_key(&pointer.source, &at, why));
        }
    }
    for (name, file) in files {
        found.files.insert(file.clone(), ConfigFile::Required);
        let Some(text) = found.read(&file, read_regular(&file)) else {
            continue;
        };
        let said = &declared[&name];
        if let Some(layer) = build::layer(root, &name, &file, &text, said, found) {
            layers.push(layer);
        }
    }
}

/// Each boundary's settings file, by boundary, with every other entry of the folder refused.
fn list(
    root: &Path,
    declared: &BTreeMap<String, Declared>,
    found: &mut Found,
) -> BTreeMap<String, PathBuf> {
    let folder = root.join(FOLDER);
    let mut files = BTreeMap::new();
    for (name, path, is_dir) in entries(&folder, found) {
        let shown = format!("{FOLDER}/{name}");
        if !is_dir {
            stray(
                found,
                &shown,
                format!(
                    "`{shown}` is no boundary's folder; `{FOLDER}` holds one folder per boundary, named after it"
                ),
            );
        } else if !declared.contains_key(&name) {
            stray(
                found,
                &shown,
                format!(
                    "`{shown}` names no boundary: no `[boundary.{name}]` is declared; rename the folder or remove it"
                ),
            );
        } else if let Some(file) = settings(&path, &shown, found) {
            files.insert(name, file);
        }
    }
    files
}

/// The boundary folder's one `settings` file. Anything else in it is refused, as is a folder
/// without one.
fn settings(folder: &Path, shown: &str, found: &mut Found) -> Option<PathBuf> {
    let mut file = None;
    for (name, path, is_dir) in entries(folder, found) {
        if name == FILE_NAME && !is_dir {
            file = Some(path);
            continue;
        }
        let at = format!("{shown}/{name}");
        let why = format!(
            "`{at}` is read by nothing; a boundary's folder holds only its `{FILE_NAME}` file"
        );
        stray(found, &at, why);
    }
    if file.is_none() {
        let why = format!("`{shown}` holds no `{FILE_NAME}` file; add it or remove the folder");
        stray(found, shown, why);
    }
    file
}

/// A folder's entries: name, path and whether it is a folder, without following a link. A folder
/// that is not there has none.
fn entries(folder: &Path, found: &mut Found) -> Vec<(String, PathBuf, bool)> {
    let listing = match std::fs::read_dir(folder) {
        Ok(listing) => listing,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => {
            unreadable(found, folder, &error);
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    for entry in listing {
        let entry = match entry.and_then(|e| Ok((e.file_type()?, e))) {
            Ok((kind, entry)) => (
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
                kind.is_dir(),
            ),
            Err(error) => {
                unreadable(found, folder, &error);
                continue;
            }
        };
        out.push(entry);
    }
    out.sort();
    out
}

fn stray(found: &mut Found, shown: &str, why: String) {
    let diag = refusal(&codes::config::BOUNDARY_SETTINGS, why);
    found.faults.push(diag.at(Location::file(shown)));
}

fn unreadable(found: &mut Found, path: &Path, error: &io::Error) {
    let why = format!("`{}` cannot be listed: {error}", path.display());
    let diag: Diagnostic = refusal(&codes::config::BOUNDARY_SETTINGS, why);
    found.faults.push(diag.at(Location::file(path)));
}

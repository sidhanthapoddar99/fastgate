//! Fable's looks: every other place where a file of an included name could have been found. A new
//! header that hides an old one changes no file the compiler read, so only a look sees it.

use super::includes::Includes;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

/// What the looks of one compile found.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Looks {
    /// Every folder the compiler searches for a header.
    pub folders: Vec<String>,
    /// For each name, one letter for each folder: `1` when something of that name was there.
    pub names: Vec<(String, String)>,
    /// Places named whole, beside a file that includes them or by an absolute name.
    pub places: Vec<(bool, String)>,
}

/// One file a compile read, and what it includes.
pub(crate) struct Read<'a> {
    pub path: &'a str,
    pub includes: &'a Includes,
}

impl Looks {
    /// The looks of a compile that read `read` and searches `folders`. `frameworks` adds the
    /// framework folder that a name with a `/` can come from.
    /// Relative paths start at `cwd`, where the compiler ran.
    pub(crate) fn of(
        read: &[Read<'_>],
        folders: Vec<String>,
        frameworks: bool,
        cwd: &Path,
    ) -> Self {
        let paths: BTreeSet<&str> = read.iter().map(|file| file.path).collect();
        let (names, places) = asked(read, &folders, frameworks);
        let (whole, names): (Vec<String>, Vec<String>) = names
            .into_iter()
            .partition(|name| Path::new(name).is_absolute());
        let places = places.into_iter().chain(whole);
        let names = names
            .into_iter()
            .map(|name| (bits_of(&folders, &name, cwd), name))
            .collect();
        let places = places.filter(|place| !paths.contains(place.as_str()));
        let places = places.map(|place| (there(cwd, &place), place)).collect();
        Self {
            folders,
            names,
            places,
        }
    }

    /// Whether every look gives the answer it gave.
    pub(crate) fn hold(&self, cwd: &Path) -> bool {
        let names = self.names.iter();
        let same = names
            .into_iter()
            .all(|(bits, name)| *bits == bits_of(&self.folders, name, cwd));
        same && self
            .places
            .iter()
            .all(|(found, place)| there(cwd, place) == *found)
    }

    /// The looks for `names` alone, in `folders`, such as the libraries a link asks for.
    pub(crate) fn names(folders: Vec<String>, names: BTreeSet<String>, cwd: &Path) -> Self {
        let names = names
            .into_iter()
            .map(|name| (bits_of(&folders, &name, cwd), name))
            .collect();
        Self {
            folders,
            names,
            places: Vec::new(),
        }
    }

    /// The folders whose entries decide what the looks found.
    pub(crate) fn listed(&self) -> BTreeSet<String> {
        let mut listed = BTreeSet::new();
        for (_, name) in &self.names {
            for folder in &self.folders {
                listed.insert(dir_of(&join(folder, name)).to_owned());
            }
        }
        for (_, place) in &self.places {
            listed.insert(dir_of(place).to_owned());
        }
        listed
    }
}

/// A name a macro gives could be any file read, from any folder read or searched.
fn computed(
    read: &[Read<'_>],
    folders: &[String],
    names: &mut BTreeSet<String>,
    places: &mut BTreeSet<String>,
) {
    let dirs: BTreeSet<&str> = read.iter().map(|file| dir_of(file.path)).collect();
    for file in read {
        let mut tails: Vec<&str> = file.path.rsplit('/').next().into_iter().collect();
        for folder in folders {
            let below = file.path.strip_prefix(folder.trim_end_matches('/'));
            if let Some(tail) = below.and_then(|rest| rest.strip_prefix('/')) {
                tails.push(tail);
            }
        }
        for tail in tails {
            names.insert(tail.to_owned());
            places.extend(dirs.iter().map(|dir| join(dir, tail)));
        }
    }
}

fn bits_of(folders: &[String], name: &str, cwd: &Path) -> String {
    let bit = |folder: &String| {
        if there(cwd, &join(folder, name)) {
            '1'
        } else {
            '0'
        }
    };
    folders.iter().map(bit).collect()
}

/// Whether something is at `path`, as the compiler's open would find it.
fn there(cwd: &Path, path: &str) -> bool {
    std::fs::metadata(cwd.join(path)).is_ok()
}

/// The folder of a path as the compiler wrote it.
pub(crate) fn dir_of(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) => "/",
        Some(at) => &path[..at],
        None => ".",
    }
}

pub(crate) fn join(dir: &str, name: &str) -> String {
    match dir {
        _ if name.starts_with('/') => name.to_owned(),
        "." => name.to_owned(),
        _ => format!("{}/{name}", dir.trim_end_matches('/')),
    }
}

/// The names the files ask for, and the places beside them a quoted name is looked for first.
fn asked(
    read: &[Read<'_>],
    folders: &[String],
    frameworks: bool,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut names, mut places) = (BTreeSet::new(), BTreeSet::new());
    for file in read {
        for name in &file.includes.quoted {
            places.insert(join(dir_of(file.path), name));
        }
        names.extend(
            file.includes
                .quoted
                .iter()
                .chain(&file.includes.angled)
                .cloned(),
        );
    }
    if read.iter().any(|file| file.includes.computed) {
        computed(read, folders, &mut names, &mut places);
    }
    if frameworks {
        let tops: Vec<String> = names
            .iter()
            .filter_map(|name| name.split_once('/'))
            .map(|(top, _)| format!("{top}.framework"))
            .collect();
        names.extend(tops);
    }
    (names, places)
}

#[cfg(test)]
mod tests;

//! Which files `.fastgate/` holds, and what each one is. A file with another name is an error,
//! because a misspelled one would silently count for nothing.

use super::keys::words::Language;
use crate::config::load::{IGNORED, PROJECT_FOLDER};
use fastgate_base::config_files::MAIN;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

/// The part for this checkout alone, which Git leaves out.
const LOCAL: &str = "local";
const SKIPS: &str = "skip.yaml";
/// The folder of the project's own programs. Nothing in it is a config file.
const SCRIPTS: &str = "scripts";
/// A file that a project keeps beside its config.
const README: &str = "README.md";

/// The folders of named files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Shelf {
    Languages,
    Recipes,
    Resources,
    Boundaries,
    Rules,
}

impl Shelf {
    pub(crate) const ALL: [Self; 5] = [
        Self::Languages,
        Self::Recipes,
        Self::Resources,
        Self::Boundaries,
        Self::Rules,
    ];

    /// The folder's name, which is also the key of its files in the merged config.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Languages => "languages",
            Self::Recipes => "recipes",
            Self::Resources => "resources",
            Self::Boundaries => "boundaries",
            Self::Rules => "rules",
        }
    }
}

/// What one file is.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Project,
    Skips,
    /// A named file of one folder, by the name without `.yaml`.
    Named(Shelf, String),
}

/// One config file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) path: PathBuf,
    pub(crate) kind: Kind,
    pub(crate) local: bool,
}

/// The files of a folder and what it held that is none, with every listing that was read.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Listed {
    pub(crate) files: Vec<Found>,
    /// Each file or folder that is no part of a config, and why.
    pub(crate) strays: Vec<(PathBuf, String)>,
    pub(crate) folders: Listings,
}

/// What each folder held, or `None` for a folder that was not there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Listings(BTreeMap<PathBuf, Option<Vec<OsString>>>);

impl Listings {
    /// Whether every folder still holds the same names.
    pub(crate) fn unchanged(&self) -> bool {
        self.moved().next().is_none()
    }

    /// The folders that do not hold the same names any more.
    pub(crate) fn moved(&self) -> impl Iterator<Item = &PathBuf> {
        let moved = self.0.iter().filter(|(folder, held)| {
            let now = names(folder);
            !now.is_ok_and(|now| now == **held)
        });
        moved.map(|(folder, _)| folder)
    }

    fn read(&mut self, folder: &Path) -> io::Result<Vec<OsString>> {
        let held = names(folder)?;
        self.0.insert(folder.to_owned(), held.clone());
        Ok(held.unwrap_or_default())
    }
}

/// What `folder` holds, sorted. The list of ignored warnings is no config, so the project's folder
/// does not name it.
fn names(folder: &Path) -> io::Result<Option<Vec<OsString>>> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let mut names = entries
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    if folder.ends_with(PROJECT_FOLDER) {
        let ignored = Path::new(IGNORED).file_name();
        names.retain(|name| Some(name.as_os_str()) != ignored);
    }
    names.sort_unstable();
    Ok(Some(names))
}

/// Whether `path`, from the main folder, can be a config file of the project, even one that was
/// deleted.
pub(crate) fn declares(path: &Path) -> bool {
    path != Path::new(IGNORED)
        && path
            .strip_prefix(PROJECT_FOLDER)
            .is_ok_and(|inside| !inside.starts_with(SCRIPTS) && !left_alone(inside))
}

/// Every file of the project's own programs in `.fastgate/scripts/`, from the main folder.
pub(crate) fn scripts(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut open = vec![Path::new(PROJECT_FOLDER).join(SCRIPTS)];
    while let Some(folder) = open.pop() {
        let entries = std::fs::read_dir(root.join(&folder));
        for entry in entries.into_iter().flatten().flatten() {
            let path = folder.join(entry.file_name());
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => open.push(path),
                _ => found.push(path),
            }
        }
    }
    found
}

/// Whether `path`, from the main folder, has the place and the name of a config file. The checks
/// count its values, so its text is no input of a boundary that has the whole project.
pub(crate) fn is_config(path: &str) -> bool {
    path.starts_with(PROJECT_FOLDER) && of(Path::new(PROJECT_FOLDER), Path::new(path)).is_some()
}

/// Whether `path`, from the main folder, is a config file for one checkout alone, which Git must
/// not hold.
pub(crate) fn is_private(path: &Path) -> bool {
    declares(path) && path.starts_with(Path::new(PROJECT_FOLDER).join(LOCAL))
}

fn left_alone(inside: &Path) -> bool {
    let name = inside.file_name().and_then(|name| name.to_str());
    name.is_some_and(is_left_alone)
}

/// Whether a file with this name is no config and no mistake either: one that a project keeps
/// beside its config, or one that a program has there for a while, such as an editor's swap file or
/// the new text of a file that is being saved.
fn is_left_alone(name: &str) -> bool {
    name.starts_with('.') || name.ends_with('~') || name == README
}

/// Every config file below `folder`, a project's `.fastgate`, and its part for this checkout.
pub(crate) fn list(folder: &Path) -> io::Result<Listed> {
    let mut listed = Listed::default();
    level(folder, false, &mut listed)?;
    let local = folder.join(LOCAL);
    if local.is_dir() {
        level(&local, true, &mut listed)?;
    }
    Ok(listed)
}

/// What the file at `path` is, when it is a config file below `folder`. Nothing is read.
pub(crate) fn of(folder: &Path, path: &Path) -> Option<Found> {
    let inside = path.strip_prefix(folder).ok()?;
    let local = inside.starts_with(LOCAL);
    let inside = inside.strip_prefix(LOCAL).unwrap_or(inside).to_str()?;
    let kind = match inside.split_once('/') {
        None if inside == MAIN => Kind::Project,
        None if inside == SKIPS => Kind::Skips,
        None => return None,
        Some((shelf, name)) => {
            let shelf = Shelf::ALL.into_iter().find(|one| one.name() == shelf)?;
            let stem = name
                .strip_suffix(".yaml")
                .filter(|stem| !stem.contains('/') && !is_left_alone(name))?;
            Kind::Named(shelf, stem.to_owned())
        }
    };
    let path = path.to_owned();
    Some(Found { path, kind, local })
}

fn level(folder: &Path, local: bool, listed: &mut Listed) -> io::Result<()> {
    for name in listed.folders.read(folder)? {
        let path = folder.join(&name);
        let Some(text) = name.to_str() else {
            listed
                .strays
                .push((path, "its name is no valid text".into()));
            continue;
        };
        if let Some(shelf) = Shelf::ALL.into_iter().find(|shelf| shelf.name() == text) {
            shelf_files(&path, shelf, local, listed)?;
            continue;
        }
        let kind = match text {
            MAIN => Kind::Project,
            SKIPS => Kind::Skips,
            _ if is_left_alone(text) => continue,
            LOCAL | SCRIPTS if !local => continue,
            _ => {
                let why = stray(text, path.is_dir());
                listed.strays.push((path, why));
                continue;
            }
        };
        listed.files.push(Found { path, kind, local });
    }
    Ok(())
}

fn shelf_files(folder: &Path, shelf: Shelf, local: bool, listed: &mut Listed) -> io::Result<()> {
    for name in listed.folders.read(folder)? {
        let path = folder.join(&name);
        let text = name.to_str().unwrap_or_default();
        if is_left_alone(text) || (shelf == Shelf::Resources && text == SCRIPTS) {
            continue;
        }
        let stem = text.strip_suffix(".yaml").filter(|stem| !stem.is_empty());
        let why = match stem {
            Some(_) if path.is_dir() => "it is a folder".to_owned(),
            Some(stem) if shelf == Shelf::Languages && Language::of_word(stem).is_none() => {
                no_language(stem)
            }
            Some(stem) => {
                let kind = Kind::Named(shelf, stem.to_owned());
                listed.files.push(Found { path, kind, local });
                continue;
            }
            None if path.is_dir() => format!("`{}/` holds no folders", shelf.name()),
            None => format!("`{}/` holds files that end in `.yaml`", shelf.name()),
        };
        listed.strays.push((path, why));
    }
    Ok(())
}

fn no_language(stem: &str) -> String {
    let words = Language::ALL.map(Language::word).join(", ");
    format!("fastgate knows no language `{stem}`; it knows {words}")
}

fn stray(name: &str, folder: bool) -> String {
    let known = Shelf::ALL.map(Shelf::name).join(", ");
    if folder {
        format!("a folder here is one of {known}, {LOCAL} and {SCRIPTS}")
    } else if name.ends_with(".yaml") || name.ends_with(".yml") {
        format!("a file here is {MAIN} or {SKIPS}; the others stand in {known}")
    } else {
        format!("a file here is {MAIN} or {SKIPS}; put a program in {SCRIPTS}/")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_of_ignored_warnings_is_no_config_and_moves_none() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(PROJECT_FOLDER);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join(MAIN), "").unwrap();
        let listed = list(&folder).unwrap();
        std::fs::write(dir.path().join(IGNORED), "").unwrap();
        assert!(listed.folders.unchanged());
        assert_eq!(list(&folder).unwrap(), listed);
        assert!(!declares(Path::new(IGNORED)));
        // A boundary can have that name.
        assert!(declares(Path::new(".fastgate/boundaries/ignored.yaml")));
    }

    #[test]
    fn a_file_that_a_program_has_there_for_a_while_is_no_mistake() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = dir.path().join(Shelf::Boundaries.name());
        std::fs::create_dir(&shelf).unwrap();
        for name in [
            ".tmpAb12",
            ".api.yaml.swp",
            ".#api.yaml",
            "api.yaml~",
            "api.yml",
        ] {
            std::fs::write(shelf.join(name), "").unwrap();
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        let listed = list(dir.path()).unwrap();
        assert_eq!(listed.files, []);
        let strays = listed.strays.iter().map(|(path, _)| path.clone());
        let typo = "api.yml";
        assert_eq!(
            strays.collect::<Vec<_>>(),
            [dir.path().join(typo), shelf.join(typo)]
        );
    }
}

//! The folder where the Rust tests of a workspace build, for the workspace's Clippy units: what both
//! need is then compiled once.

use crate::inputs::Surroundings;
use fastgate_base::path::{canonical, lexical};
use fastgate_workspace::check::{Tool, Unit};
use fastgate_workspace::config::Run;
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Two steps of the slowest clock that stamps files. A watch of the checkout starts one step back,
/// so that a change in the same step counts, and must not count what is made here.
const STAMPS_AGE: Duration = Duration::from_millis(20);

/// For each Cargo workspace that one of `units` checks, by its folder, where all of its tests in
/// `runs` build. A workspace whose tests build in several folders, in one that Clippy may not use, or
/// from other surroundings than Clippy's, has none. A missing folder is made here, before anything
/// watches the checkout.
pub fn of_tests<'a>(
    root: &Path,
    units: impl Iterator<Item = &'a Unit>,
    runs: impl Iterator<Item = &'a Run>,
) -> BTreeMap<PathBuf, PathBuf> {
    let places: Vec<PathBuf> = units
        .filter(|unit| unit.tool == Tool::Clippy)
        .filter_map(|unit| canonical(unit.cwd(root)).ok())
        .collect();
    if places.is_empty() {
        return BTreeMap::new();
    }
    let around: BTreeMap<&PathBuf, Option<Surroundings>> = places
        .iter()
        .map(|place| (place, Surroundings::of(place, &BTreeMap::new()).ok()))
        .collect();
    let mut found: BTreeMap<PathBuf, BTreeSet<PathBuf>> = BTreeMap::new();
    let mut apart = BTreeSet::new();
    for run in runs {
        let paths = match crate::builds::disk_paths(root, run) {
            None => continue,
            Some(Ok(paths)) => paths,
            // Tests that build in an unknown place may be any workspace's.
            Some(Err(_)) => return BTreeMap::new(),
        };
        // Cargo's target folder comes first, and the workspace before the working folder at the end.
        let [target, .., workspace, _] = paths.as_slice() else {
            continue;
        };
        let Ok(workspace) = canonical(workspace) else {
            continue;
        };
        match clippy_builds_alike(&around, &workspace, (root, run)) {
            Some(alike) if marked(&workspace) => {
                if !alike {
                    apart.insert(workspace.clone());
                }
            }
            _ => continue,
        }
        found.entry(workspace).or_default().insert(lexical(target));
    }
    found.retain(|workspace, _| !apart.contains(workspace));
    let Ok(root) = canonical(root) else {
        return BTreeMap::new();
    };
    let mut made = Vec::new();
    let one = |(workspace, folders): (PathBuf, BTreeSet<PathBuf>)| {
        let mut folders = folders.into_iter();
        let (Some(folder), None) = (folders.next(), folders.next()) else {
            return None;
        };
        Some((workspace, usable(&root, &folder, &mut made)?))
    };
    let usable = found.into_iter().filter_map(one).collect();
    if !made.is_empty() {
        std::thread::sleep(STAMPS_AGE);
    }
    usable
}

/// What says where a Clippy unit builds: the same for units that wait for each other's builds. It
/// is the folder of its workspace's tests in `folders`, else the workspace. `None` for another tool
/// and for a workspace that cannot be found.
pub fn builds_in(
    root: &Path,
    unit: &Unit,
    folders: &BTreeMap<PathBuf, PathBuf>,
) -> Option<PathBuf> {
    if unit.tool != Tool::Clippy {
        return None;
    }
    let manifest = unit.cwd(root).join("Cargo.toml");
    let workspace = crate::builds::workspace::root_of(root, manifest.to_str()?).ok()?;
    let workspace = canonical(&workspace).ok()?;
    Some(folders.get(&workspace).cloned().unwrap_or(workspace))
}

/// Whether every Clippy unit in `workspace` calls Cargo from the same surroundings as the test build
/// of `run`. `None` when no unit is there. What cannot be read is not the same, and neither is a
/// test build under a `wrap`, which can set anything.
fn clippy_builds_alike(
    units: &BTreeMap<&PathBuf, Option<Surroundings>>,
    workspace: &Path,
    (root, run): (&Path, &Run),
) -> Option<bool> {
    let inside = units
        .iter()
        .filter(|(place, _)| place.starts_with(workspace));
    let mut inside = inside.map(|(_, around)| around).peekable();
    inside.peek()?;
    if !run.wrap.is_empty() {
        return Some(false);
    }
    let tests = canonical(run.cwd.as_deref().unwrap_or(root)).ok();
    let tests = tests.and_then(|cwd| Surroundings::of(&cwd, &run.env).ok());
    Some(inside.all(|unit| matches!((unit, &tests), (Some(unit), Some(tests)) if unit.same(tests))))
}

/// Whether a Clippy that runs in `place` leaves Cargo's marker in its build folder. A scan of the
/// checkout takes a folder without it for input. Cargo writes none for a call that keeps a compiler
/// wrapper out.
pub(super) fn marked(place: &Path) -> bool {
    let get = |name: &str| std::env::var_os(name);
    get("CARGO_CACHE_RUSTC_INFO").is_none_or(|value| value != "0")
        && !crate::inputs::cargo::names_build(place, get, "rustc-wrapper")
}

/// The real path of `folder`, made when it is missing, if it lies in the checkout `root` and Git
/// ignores all of it: other checkouts never build there, and a scan of the checkout passes it by.
/// Nothing is made for a folder that does not suit. Each folder made on the way is added to `made`.
fn usable(root: &Path, folder: &Path, made: &mut Vec<PathBuf>) -> Option<PathBuf> {
    // The part that is there says where the rest will be, whatever links lead to it.
    let there = folder.ancestors().find(|part| part.exists())?;
    let missing = folder.strip_prefix(there).ok()?;
    let mut real = canonical(there).ok()?;
    let whole = real.join(missing);
    if whole == root || !whole.starts_with(root) || !real.starts_with(root) {
        return None;
    }
    if !missing.as_os_str().is_empty() && !fastgate_workspace::git::would_ignore(&real, missing) {
        return None;
    }
    for name in missing {
        real.push(name);
        match std::fs::create_dir(&real) {
            Ok(()) => made.push(real.clone()),
            Err(why) if why.kind() == ErrorKind::AlreadyExists => {}
            Err(_) => return None,
        }
    }
    fastgate_workspace::git::ignored_whole(&real)
        .unwrap_or(false)
        .then_some(real)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_folder_that_does_not_suit_leaves_the_checkout_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let base = canonical(dir.path()).unwrap();
        let (root, outside) = (base.join("checkout"), base.join("outside"));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fastgate_workspace::git::run_git(&root, &["init", "-q"], &[]).unwrap();
        fs::write(root.join(".gitignore"), "/target\n/away\n/taken\n").unwrap();
        fs::write(root.join("taken"), "a file").unwrap();
        fastgate_base::fs::link::symlink(&outside, &root.join("away")).unwrap();
        let mut made = Vec::new();
        for refused in ["away/target", "kept/target", "taken/target", ""] {
            assert_eq!(
                usable(&root, &root.join(refused), &mut made),
                None,
                "{refused}"
            );
        }
        assert_eq!(usable(&root, &base.join("elsewhere"), &mut made), None);
        assert!(made.is_empty(), "{made:?}");
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        assert!(!root.join("kept").exists());

        let deep = root.join("target/one");
        assert_eq!(usable(&root, &deep, &mut made), Some(deep.clone()));
        assert_eq!(made, [root.join("target"), deep.clone()]);
        assert_eq!(usable(&root, &deep, &mut Vec::new()), Some(deep));
    }
}

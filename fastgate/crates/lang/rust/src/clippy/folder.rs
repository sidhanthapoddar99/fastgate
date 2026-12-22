//! The folder where the Rust tests of a workspace build, for the workspace's Clippy units: what both
//! need is then compiled once.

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
/// `runs` build. A workspace whose tests build in several folders, or in one that Clippy may not
/// use, has none. A missing folder is made here, before anything watches the checkout.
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
    let mut found: BTreeMap<PathBuf, BTreeSet<PathBuf>> = BTreeMap::new();
    for run in runs {
        let Some(Ok(paths)) = crate::builds::disk_paths(root, run) else {
            continue;
        };
        // Cargo's target folder comes first, and the workspace before the working folder at the end.
        let [target, .., workspace, _] = paths.as_slice() else {
            continue;
        };
        let inside: Vec<_> = (places.iter())
            .filter(|place| place.starts_with(workspace))
            .collect();
        if !inside.is_empty() && inside.iter().all(|place| marked(place)) {
            let folders = found.entry(workspace.clone()).or_default();
            folders.insert(lexical(target));
        }
    }
    let mut made = Vec::new();
    let one = |(workspace, folders): (PathBuf, BTreeSet<PathBuf>)| {
        let mut folders = folders.into_iter();
        let (Some(folder), None) = (folders.next(), folders.next()) else {
            return None;
        };
        Some((workspace, usable(root, &folder, &mut made)?))
    };
    let usable = found.into_iter().filter_map(one).collect();
    if !made.is_empty() {
        std::thread::sleep(STAMPS_AGE);
    }
    usable
}

/// Whether a Clippy that runs in `place` leaves Cargo's marker in its build folder. A scan of the
/// checkout takes a folder without it for input. Cargo writes none for a call that keeps a compiler
/// wrapper out.
fn marked(place: &Path) -> bool {
    let get = |name: &str| std::env::var_os(name);
    get("CARGO_CACHE_RUSTC_INFO").is_none_or(|value| value != "0")
        && !crate::inputs::cargo::names_build(place, get, "rustc-wrapper")
}

/// The real path of `folder`, made when it is missing, if it lies in the checkout and Git ignores
/// all of it: other checkouts never build there, and a scan of the checkout passes it by. Each
/// folder made on the way is added to `all`.
fn usable(root: &Path, folder: &Path, all: &mut Vec<PathBuf>) -> Option<PathBuf> {
    let mut made = Vec::new();
    if folder.starts_with(root) {
        make(root, folder, &mut made)?;
    }
    all.extend(made.iter().cloned());
    let real = canonical(folder).ok()?;
    let inside = canonical(root).is_ok_and(|root| real != root && real.starts_with(root));
    if inside && fastgate_workspace::git::ignored_whole(&real).unwrap_or(false) {
        return Some(real);
    }
    // Only an empty folder goes, so nothing that anybody put there is lost.
    for folder in made.iter().rev() {
        let _ = std::fs::remove_dir(folder);
    }
    None
}

/// Makes `folder` below `root`, and adds each folder that was missing to `made`.
fn make(root: &Path, folder: &Path, made: &mut Vec<PathBuf>) -> Option<()> {
    let parent = folder.parent()?;
    if parent != root && parent.starts_with(root) {
        make(root, parent, made)?;
    }
    match std::fs::create_dir(folder) {
        Ok(()) => made.push(folder.to_owned()),
        Err(why) if why.kind() == ErrorKind::AlreadyExists => {}
        Err(_) => return None,
    }
    Some(())
}

//! The search of a lane's build folder for what Cargo did not make, and the removal of it.

use fastgate_base::fs::file;
use std::collections::BTreeSet;
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};

/// What Cargo and fastgate make at the top of Cargo's build folder, beside one folder per profile.
const TOP: [&str; 3] = ["CACHEDIR.TAG", ".rustc_info.json", "tmp"];
/// How every name starts that fastgate's check for stale builds gives there.
const OURS: &str = ".fastgate-";
/// What marks a profile's folder.
const PROFILE_LOCK: &str = ".cargo-build-lock";
const PROFILE: [&str; 2] = ["build", "incremental"];
/// What Cargo keeps for one unit.
const UNIT: [&str; 3] = ["fingerprint", "out", "run"];

/// A name in a folder, its path and its own metadata.
type Entry = (String, PathBuf, Metadata);

/// The entries of `dir` with their own metadata, or none when there is no such folder.
fn entries(dir: &Path) -> Result<Vec<Entry>, String> {
    let unread = |why| format!("{} could not be read: {why}", dir.display());
    let listed = match fs::read_dir(dir) {
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        listed => listed.map_err(unread)?,
    };
    listed
        .map(|entry| {
            let entry = entry.map_err(unread)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            Ok((name, entry.path(), entry.metadata().map_err(unread)?))
        })
        .collect()
}

/// Each profile's folder in a build folder.
fn profiles(build: &Path) -> Result<impl Iterator<Item = PathBuf>, String> {
    let locked = |path: &PathBuf| path.join(PROFILE_LOCK).is_file();
    let folders = entries(build)?
        .into_iter()
        .filter(|(_, _, meta)| meta.is_dir());
    Ok(folders
        .map(|(_, path, _)| path)
        .filter(move |path| locked(path)))
}

/// Removes from a build folder what a test or a build script left that the next checkout's tests or
/// builds could read: a name that Cargo does not make, and an outside crate's unit with a file that
/// changed after Cargo recorded the unit, or that watches a file of another checkout. Cargo makes
/// the unit again. The packages `own` are the checkouts' own, whose units no other checkout reads.
pub(super) fn keep_only_cargos_files(
    build: &Path,
    own: &BTreeSet<String>,
    checkouts: (&Path, &[&Path]),
) -> Result<(), String> {
    let kept: BTreeSet<PathBuf> = profiles(build)?.collect();
    for (name, path, _) in entries(build)? {
        if !TOP.contains(&name.as_str()) && !name.starts_with(OURS) && !kept.contains(&path) {
            remove(&path)?;
        }
    }
    for profile in kept {
        for (name, path, meta) in entries(&profile)? {
            let cargos = PROFILE.contains(&name.as_str()) && meta.is_dir();
            if !cargos && name != PROFILE_LOCK {
                remove(&path)?;
            }
        }
        for (package, path, meta) in entries(&profile.join("build"))? {
            if !meta.is_dir() {
                remove(&path)?;
            } else if !own.contains(&package) {
                for (_, unit, meta) in entries(&path)? {
                    if !meta.is_dir() {
                        remove(&unit)?;
                    } else if !unchanged(&unit)? || watches_another(&unit, checkouts) {
                        remove_unit(&unit)?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Whether an outside crate's unit holds only what Cargo makes, and nothing that changed after
/// Cargo recorded it. Cargo builds a unit without a record again, but a build script finds what the
/// one that failed left there.
fn unchanged(unit: &Path) -> Result<bool, String> {
    let foreign = |(name, _, meta): &Entry| !UNIT.contains(&name.as_str()) || !meta.is_dir();
    if entries(unit)?.iter().any(foreign) {
        return Ok(false);
    }
    let files = entries(&unit.join("fingerprint"))?;
    let done = files.iter().filter(|(name, _, _)| name.ends_with(".json"));
    let Some(recorded) = done.map(|(_, _, meta)| file::modified(meta)).max() else {
        return Ok(false);
    };
    let mut open = vec![unit.join("out"), unit.join("run")];
    while let Some(dir) = open.pop() {
        // A folder's own time tells of a file that was removed, or added with an old time.
        let own = fs::symlink_metadata(&dir).ok();
        let own = own.map(|meta| (String::new(), dir.clone(), meta));
        for (_, path, meta) in entries(&dir)?.into_iter().chain(own) {
            // A program can put a file's old time back, but not the time of its last change.
            if file::changed(&meta).is_some_and(|when| when > recorded) {
                return Ok(false);
            }
            if meta.is_dir() && path != dir {
                open.push(path);
            }
        }
    }
    Ok(true)
}

/// Whether the build script that ran for `unit` named a file below one of the checkouts `others` and
/// not below `this` one. Cargo would look at that file, and not at this checkout's.
fn watches_another(unit: &Path, (this, others): (&Path, &[&Path])) -> bool {
    let told = fs::read(unit.join("run/stdout")).unwrap_or_default();
    let told = String::from_utf8_lossy(&told);
    let named = told.lines().filter_map(|line| {
        let line = line.trim().strip_prefix("cargo:")?;
        let line = line.strip_prefix(':').unwrap_or(line);
        Some(Path::new(line.strip_prefix("rerun-if-changed=")?))
    });
    let mut real = named.filter_map(|path| {
        let mut there = path.ancestors();
        there.find_map(|path| fastgate_base::path::canonical(path).ok())
    });
    // One checkout can lie in another, and then the longer path tells whose the file is.
    let depth = |root: &Path| root.components().count();
    real.any(|path| {
        let holds = |root: &&&Path| path.starts_with(root);
        let other = others.iter().filter(holds).map(|root| depth(root)).max();
        other > path.starts_with(this).then(|| depth(this))
    })
}

/// What a build folder holds for one checkout alone, as paths below it: the units of the packages
/// `own`, and the folders for incremental builds, which Cargo makes for no outside crate.
pub(super) fn of_one_checkout(
    build: &Path,
    own: &BTreeSet<String>,
) -> Result<Vec<PathBuf>, String> {
    let mut found = Vec::new();
    for profile in profiles(build)? {
        found.extend(entries(&profile.join("incremental"))?);
        for (package, path, _) in entries(&profile.join("build"))? {
            if own.contains(&package) {
                found.extend(entries(&path)?);
            }
        }
    }
    let below = |(_, path, _): Entry| path.strip_prefix(build).ok().map(Path::to_owned);
    Ok(found.into_iter().filter_map(below).collect())
}

/// Removes a unit, and first Cargo's record of it, so that a removal that stops leaves no unit that
/// looks whole. An incremental folder has no record.
pub(super) fn remove_unit(unit: &Path) -> Result<(), String> {
    remove(&unit.join("fingerprint"))?;
    remove(unit)
}

/// Removes the file or folder at `path`, closed folders too. It follows no link.
pub(in crate::builds) fn remove(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    let removed = fastgate_base::fs::tree::remove(path);
    #[cfg(not(target_os = "linux"))]
    let removed: std::io::Result<()> = Err(std::io::ErrorKind::Unsupported.into());
    removed.map_err(|why| format!("{} could not be removed: {why}", path.display()))
}

/// The bytes of the files under `dir`.
pub(in crate::builds) fn bytes(dir: &Path) -> u64 {
    let size = |(_, path, meta): Entry| match meta.is_dir() {
        true => bytes(&path),
        false => meta.len(),
    };
    entries(dir).unwrap_or_default().into_iter().map(size).sum()
}

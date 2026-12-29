//! Exclusive acquisition of Cargo's own build-directory lock files before the last retry removes
//! any fingerprint folder.
//!
//! Cargo locks `<profile>/.cargo-build-lock` (new per-unit build-dir layout) and
//! `<profile>/.cargo-lock` (classic layout / artifact directory). Taking every applicable lock
//! exclusively with try-lock and drop-all-on-contention guarantees the reset never removes a
//! fingerprint while another `cargo` or `fastgate` compiles in it and can never deadlock with Cargo.

use fastgate_base::fs::flock::{FileLock, open_lock_file};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{Metadata, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(20);
const BUILD_LOCK: &str = ".cargo-build-lock";
const ARTIFACT_LOCK: &str = ".cargo-artifact-lock";
const LEGACY_LOCK: &str = ".cargo-lock";

/// Takes every lock in `paths` exclusively, waiting until `deadline`. Returns `Ok(None)` when they
/// could not all be had in time.
pub(in crate::stale_guard) fn acquire_all(
    paths: &[PathBuf],
    deadline: Instant,
) -> Result<Option<Vec<FileLock>>, String> {
    loop {
        if let Some(locks) = try_acquire_all(paths)? {
            return Ok(Some(locks));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        std::thread::sleep(POLL.min(remaining));
    }
}

fn try_acquire_all(paths: &[PathBuf]) -> Result<Option<Vec<FileLock>>, String> {
    let mut held = Vec::with_capacity(paths.len());
    for path in paths {
        let file = open_lock_file(path)
            .map_err(|why| format!("could not open build lock {}: {why}", path.display()))?;
        match FileLock::try_exclusive(file) {
            Ok(lock) => held.push(lock),
            Err(TryLockError::WouldBlock) => {
                // Drop every already-taken lock before backing off so lock order can never deadlock.
                drop(held);
                return Ok(None);
            }
            Err(TryLockError::Error(why)) => {
                return Err(format!(
                    "could not take build lock {}: {why}",
                    path.display()
                ));
            }
        }
    }
    Ok(Some(held))
}

/// Finds Cargo's lock file paths for every profile directory that owns one of `folders`. A profile
/// with no lock file yet gets the one that its layout uses.
pub(in crate::stale_guard) fn cargo_lock_paths(
    build_dir: &Path,
    folders: &[PathBuf],
) -> Vec<PathBuf> {
    let canonical = super::super::discover::real(build_dir);
    let mut paths = BTreeSet::new();
    for folder in folders {
        let below = folder.strip_prefix(build_dir);
        let Ok(below) = below.or_else(|_| folder.strip_prefix(&canonical)) else {
            continue;
        };
        let is_marker = |part: &&OsStr| *part == "build" || *part == ".fingerprint";
        let Some(marker) = below.iter().find(is_marker) else {
            continue;
        };
        let profile: PathBuf = below.iter().take_while(|part| !is_marker(part)).collect();
        let lock = |name| build_dir.join(&profile).join(name);
        let known = [BUILD_LOCK, ARTIFACT_LOCK, LEGACY_LOCK].map(lock);
        let used = if marker == "build" {
            BUILD_LOCK
        } else {
            LEGACY_LOCK
        };
        if !known.iter().any(|path| path.exists()) {
            paths.insert(lock(used));
        }
        paths.extend(known.into_iter().filter(|path| path.exists()));
    }
    paths.into_iter().collect()
}

/// Empties a Cargo unit's fingerprint hash file (truncating it to 0 bytes, as Cargo itself does
/// before compiling) after verifying the file sits strictly inside `output_dir` with no symlink
/// components and resides in a Cargo `fingerprint` or `.fingerprint` directory.
pub(in crate::stale_guard) fn empty_hash_file(
    output_dir: &Path,
    hash_file: &Path,
) -> Result<(), String> {
    let markers = ["fingerprint", ".fingerprint"];
    let (cur, meta) = verified_build_path(output_dir, hash_file, &markers)?;
    if !meta.is_file() {
        return Err(format!("fingerprint path {} is not a file", cur.display()));
    }
    let file = std::fs::OpenOptions::new().write(true).open(&cur);
    let file = file.map_err(failed("open", &cur, " for truncation"))?;
    file.set_len(0).map_err(failed("empty", &cur, ""))
}

/// What a system error on `path` becomes.
fn failed(what: &str, path: &Path, after: &str) -> impl FnOnce(std::io::Error) -> String {
    let path = path.display();
    move |why| format!("could not {what} {path}{after}: {why}")
}

/// Removes one named unit's fingerprint folder after verifying it sits strictly inside `output_dir`
/// with no symlink components. The unit's outputs stay, because another run may have just built
/// them and be about to start its tests from them.
pub(in crate::stale_guard) fn remove_fingerprint(
    output_dir: &Path,
    folder: &Path,
) -> Result<(), String> {
    let (cur, meta) = match verified_build_path(output_dir, folder, &["build", ".fingerprint"]) {
        Ok(found) => found,
        Err(_) if !folder.exists() => return Ok(()),
        Err(why) => return Err(why),
    };
    if !meta.is_dir() {
        return Err(format!("unit path {} is not a directory", cur.display()));
    }
    std::fs::remove_dir_all(&cur).map_err(failed("remove fingerprint", &cur, ""))
}

fn verified_build_path(
    output_dir: &Path,
    target: &Path,
    required_ancestors: &[&str],
) -> Result<(PathBuf, Metadata), String> {
    let canon_out = fastgate_base::path::canonical(output_dir).map_err(failed(
        "resolve output dir",
        output_dir,
        "",
    ))?;
    let below = target.strip_prefix(output_dir);
    let rel = below
        .or_else(|_| target.strip_prefix(&canon_out))
        .map_err(|_| {
            let (target, output) = (target.display(), output_dir.display());
            format!("refusing to modify {target} outside output dir {output}")
        })?;
    let mut cur = canon_out;
    let mut found = None;
    for name in rel {
        cur.push(name);
        let meta = std::fs::symlink_metadata(&cur).map_err(failed("inspect", &cur, ""))?;
        if meta.is_symlink() {
            #[cfg(target_os = "linux")]
            if let Ok(ram) = std::fs::read_link(&cur)
                && crate::builds::incremental::outputs::owned(&cur, &ram)
            {
                cur = ram;
                found = Some(std::fs::symlink_metadata(&cur).map_err(failed("inspect", &cur, ""))?);
                continue;
            }
            return Err(format!(
                "refusing to follow symlink component at {}",
                cur.display()
            ));
        }
        found = Some(meta);
    }
    let is_unit = rel
        .iter()
        .any(|name| required_ancestors.iter().any(|m| name == *m));
    found
        .filter(|_| is_unit)
        .map(|meta| (cur.clone(), meta))
        .ok_or_else(|| format!("refusing to modify non-unit path {}", cur.display()))
}

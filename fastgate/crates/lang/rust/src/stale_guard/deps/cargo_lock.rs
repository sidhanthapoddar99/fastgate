//! Exclusive acquisition of Cargo's own build-directory lock files before the last retry removes
//! any fingerprint folder.
//!
//! Cargo locks `<profile>/.cargo-build-lock` (new per-unit build-dir layout) and
//! `<profile>/.cargo-lock` (classic layout / artifact directory). Taking every applicable lock
//! exclusively with try-lock and drop-all-on-contention guarantees the reset never removes a
//! fingerprint while another `cargo` or `fastgate` compiles in it and can never deadlock with Cargo.

use fastgate_base::fs::flock::{FileLock, open_lock_file};
use std::collections::BTreeSet;
use std::fs::TryLockError;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(20);
const BUILD_LOCK: &str = ".cargo-build-lock";
const ARTIFACT_LOCK: &str = ".cargo-artifact-lock";
const LEGACY_LOCK: &str = ".cargo-lock";

/// Holds Cargo's exclusive profile lock(s) strictly across the last retry's reset.
pub(in crate::stale_guard) struct CargoLockGuard {
    _locks: Vec<FileLock>,
}

/// Acquires Cargo's exclusive build lock(s) for every profile directory containing a folder in
/// `folders`, waiting until `deadline`. Returns `Ok(None)` when the lock could not be had in time
/// so the caller skips folder removal rather than removing without the lock.
pub(in crate::stale_guard) fn acquire_for_folders(
    build_dir: &Path,
    folders: &[PathBuf],
    deadline: Instant,
) -> Result<Option<CargoLockGuard>, String> {
    let lock_paths = cargo_lock_paths(build_dir, folders);
    let locks = acquire_all(&lock_paths, deadline)?;
    Ok(locks.map(|locks| CargoLockGuard { _locks: locks }))
}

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

/// Finds Cargo's lock file paths for every profile directory that owns one of `folders`.
pub(in crate::stale_guard) fn cargo_lock_paths(
    build_dir: &Path,
    folders: &[PathBuf],
) -> Vec<PathBuf> {
    let canon_build =
        fastgate_base::path::canonical(build_dir).unwrap_or_else(|_| build_dir.to_path_buf());
    let mut paths = BTreeSet::new();
    for folder in folders {
        let Some((profile_dir, is_build_layout)) = profile_dir_for(build_dir, &canon_build, folder)
        else {
            continue;
        };
        let build_lock = profile_dir.join(BUILD_LOCK);
        let artifact_lock = profile_dir.join(ARTIFACT_LOCK);
        let legacy_lock = profile_dir.join(LEGACY_LOCK);
        let has_build = build_lock.exists();
        let has_artifact = artifact_lock.exists();
        let has_legacy = legacy_lock.exists();
        if has_build {
            paths.insert(build_lock.clone());
        }
        if has_artifact {
            paths.insert(artifact_lock);
        }
        if has_legacy {
            paths.insert(legacy_lock.clone());
        }
        if !has_build && !has_artifact && !has_legacy {
            if is_build_layout {
                paths.insert(build_lock);
            } else {
                paths.insert(legacy_lock);
            }
        }
    }
    paths.into_iter().collect()
}

fn profile_dir_for(build_dir: &Path, canon_build: &Path, folder: &Path) -> Option<(PathBuf, bool)> {
    let (base, rel) = if let Ok(rel) = folder.strip_prefix(build_dir) {
        (build_dir, rel)
    } else if let Ok(rel) = folder.strip_prefix(canon_build) {
        (canon_build, rel)
    } else {
        return None;
    };
    let mut cur = base.to_path_buf();
    for comp in rel.components() {
        if let Component::Normal(name) = comp {
            if name == "build" {
                return Some((cur, true));
            }
            if name == ".fingerprint" {
                return Some((cur, false));
            }
            cur.push(name);
        }
    }
    None
}

/// Empties a Cargo unit's fingerprint hash file (truncating it to 0 bytes, as Cargo itself does
/// before compiling) after verifying the file sits strictly inside `output_dir` with no symlink
/// components and resides in a Cargo `fingerprint` or `.fingerprint` directory.
pub(in crate::stale_guard) fn empty_hash_file(
    output_dir: &Path,
    hash_file: &Path,
) -> Result<(), String> {
    let cur = verified_build_path(output_dir, hash_file, &["fingerprint", ".fingerprint"])?;
    let meta = std::fs::symlink_metadata(&cur)
        .map_err(|why| format!("could not inspect {}: {why}", cur.display()))?;
    if !meta.is_file() {
        return Err(format!("fingerprint path {} is not a file", cur.display()));
    }
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&cur)
        .map_err(|why| format!("could not open {} for truncation: {why}", cur.display()))?;
    file.set_len(0)
        .map_err(|why| format!("could not empty {}: {why}", cur.display()))?;
    Ok(())
}

/// Removes one named unit's fingerprint folder after verifying it sits strictly inside `output_dir`
/// with no symlink components. The unit's outputs stay, because another run may have just built
/// them and be about to start its tests from them.
pub(in crate::stale_guard) fn remove_fingerprint(
    output_dir: &Path,
    folder: &Path,
) -> Result<(), String> {
    let cur = match verified_build_path(output_dir, folder, &["build", ".fingerprint"]) {
        Ok(p) => p,
        Err(_) if !folder.exists() => return Ok(()),
        Err(why) => return Err(why),
    };
    let meta = std::fs::symlink_metadata(&cur)
        .map_err(|why| format!("could not inspect {}: {why}", cur.display()))?;
    if !meta.is_dir() {
        return Err(format!("unit path {} is not a directory", cur.display()));
    }
    std::fs::remove_dir_all(&cur)
        .map_err(|why| format!("could not remove fingerprint {}: {why}", cur.display()))
}

fn verified_build_path(
    output_dir: &Path,
    target: &Path,
    required_ancestors: &[&str],
) -> Result<PathBuf, String> {
    let canon_out = fastgate_base::path::canonical(output_dir).map_err(|why| {
        format!(
            "could not resolve output dir {}: {why}",
            output_dir.display()
        )
    })?;
    let rel = target
        .strip_prefix(output_dir)
        .or_else(|_| target.strip_prefix(&canon_out))
        .map_err(|_| {
            format!(
                "refusing to modify {} outside output dir {}",
                target.display(),
                output_dir.display()
            )
        })?;
    let mut cur = canon_out;
    let mut saw_marker = false;
    for comp in rel.components() {
        let name = comp.as_os_str();
        if required_ancestors.iter().any(|m| name == *m) {
            saw_marker = true;
        }
        cur.push(name);
        let meta = std::fs::symlink_metadata(&cur)
            .map_err(|why| format!("could not inspect {}: {why}", cur.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "refusing to follow symlink component at {}",
                cur.display()
            ));
        }
    }
    if !saw_marker {
        return Err(format!(
            "refusing to modify non-unit path {}",
            cur.display()
        ));
    }
    Ok(cur)
}

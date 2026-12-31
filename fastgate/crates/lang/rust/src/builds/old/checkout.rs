//! The limit covers the checkout's whole build folder. Only a complete
//! workspace compile unit with a newer sibling can go towards it.

mod units;

use super::{Cleaned, Folder, Size, hold, profiles, recent, removable, versions};
use fastgate_base::fs::file;
use fastgate_base::time::unix_ms;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;
use units::Unit;

pub(super) fn same_disk(root: &Path, path: &Path) -> bool {
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    meta.is_dir() && same_device(root, &meta)
}

fn same_device(root: &Path, meta: &fs::Metadata) -> bool {
    root.symlink_metadata()
        .is_ok_and(|here| versions::device(&here) == versions::device(meta))
}

/// Adding another unit changes its package folder, even when Cargo wrote
/// nothing else at the top of the profile.
fn packages(build: &Path, profiles: &[PathBuf]) -> Vec<PathBuf> {
    profiles
        .iter()
        .map(|profile| profile.join("build"))
        .filter(|dir| same_disk(build, dir))
        .flat_map(|dir| versions::folders(&dir))
        .filter(|dir| same_disk(build, dir))
        .collect()
}

fn changed(packages: &[PathBuf], since: u64) -> bool {
    since == 0
        || packages.iter().any(|dir| {
            let written = dir.symlink_metadata().and_then(|meta| meta.modified()).ok();
            written.and_then(unix_ms).is_none_or(|time| time >= since)
        })
}

/// Count hard links once. Never descend into a link or another filesystem.
pub(super) fn measure(build: &Path, until: Option<Instant>, freeing: bool) -> Option<u64> {
    let disk = versions::device(&build.symlink_metadata().ok()?);
    let mut bytes = 0u64;
    let mut links = HashSet::new();
    let mut dirs = vec![build.to_owned()];
    while let Some(dir) = dirs.pop() {
        if until.is_some_and(|end| Instant::now() >= end) {
            return None;
        }
        for entry in fs::read_dir(dir).ok()? {
            let entry = entry.ok()?;
            let meta = entry.metadata().ok()?;
            if versions::device(&meta) != disk || meta.is_symlink() {
                if freeing {
                    return None;
                }
                continue;
            }
            if meta.is_dir() {
                dirs.push(entry.path());
            } else if meta.is_file()
                && (!file::has_other_names(&meta)
                    || !freeing && links.insert(file::id_with_metadata(&entry.path(), &meta).ok()?))
            {
                bytes = bytes.checked_add(meta.len())?;
            }
        }
    }
    Some(bytes)
}

impl Folder {
    /// Measures the folder after growth since `since` (zero forces a look).
    /// Preview takes the same locks but writes nothing.
    pub fn trim(
        &self,
        limit: u64,
        since: u64,
        apply: bool,
        until: Option<Instant>,
    ) -> (Size, Cleaned) {
        let folder = self.build.display().to_string();
        let mut size = Size {
            folder: folder.clone(),
            ..Size::default()
        };
        let mut cleaned = Cleaned {
            folder,
            ..Cleaned::default()
        };
        if limit == 0 || self.workspace.is_none() || !removable(&self.build) {
            return (size, cleaned);
        }
        self.trim_locked(limit, since, apply, until, &mut size, &mut cleaned);
        if apply && size.old_versions > 0 && cleaned.failed.is_empty() {
            self.delete(until, &mut cleaned);
        }
        (size, cleaned)
    }

    fn trim_locked(
        &self,
        limit: u64,
        since: u64,
        apply: bool,
        until: Option<Instant>,
        size: &mut Size,
        cleaned: &mut Cleaned,
    ) {
        let profiles = profiles(&self.build);
        if profiles.is_empty() {
            return;
        }
        let Some(_held) = profiles
            .iter()
            .map(|dir| hold(dir))
            .collect::<Option<Vec<_>>>()
        else {
            cleaned.busy = true;
            return;
        };
        let packages = packages(&self.build, &profiles);
        if !changed(&packages, since) {
            return;
        }
        let Some(bytes) = measure(&self.build, until, false) else {
            cleaned.unfinished = true;
            return;
        };
        size.bytes = bytes;
        if bytes > limit {
            self.select(packages, limit, apply, until, size, cleaned);
        }
    }

    fn select(
        &self,
        packages: Vec<PathBuf>,
        limit: u64,
        apply: bool,
        until: Option<Instant>,
        size: &mut Size,
        cleaned: &mut Cleaned,
    ) {
        let Some(used) = recent::read(&self.build, apply) else {
            cleaned.unfinished = true;
            return;
        };
        let mut old = Vec::new();
        let Some(copies) = self.copies(packages, used, until) else {
            cleaned.unfinished = true;
            return;
        };
        for unit in copies {
            if size.bytes.saturating_sub(size.old_bytes) <= limit - limit / 5 {
                break;
            }
            size.old_bytes += unit.bytes;
            old.push(unit.path);
        }
        size.old_versions = old.len();
        if apply && !old.is_empty() {
            if self.make_aside() {
                self.retire(old, usize::MAX);
            } else {
                cleaned
                    .failed
                    .push(format!("could not use {}", self.aside().display()));
            }
        }
    }

    fn copies(
        &self,
        packages: Vec<PathBuf>,
        used: BTreeSet<PathBuf>,
        until: Option<Instant>,
    ) -> Option<Vec<Unit>> {
        let workspace = self.workspace.as_ref()?;
        let mut groups = BTreeMap::<_, Vec<Unit>>::new();
        let mut members = units::Members::default();
        for package in packages {
            let paths = versions::folders(&package);
            if paths.len() < 2 {
                continue;
            }
            for path in paths {
                if until.is_some_and(|end| Instant::now() >= end) {
                    return None;
                }
                if same_disk(&self.build, &path)
                    && let Some((group, unit)) =
                        units::read(workspace, &self.build, path, &mut members)
                {
                    groups.entry(group).or_default().push(unit);
                }
            }
        }
        self.older(groups, &used)
    }

    fn older(
        &self,
        groups: BTreeMap<units::Group, Vec<Unit>>,
        used: &BTreeSet<PathBuf>,
    ) -> Option<Vec<Unit>> {
        let mut old = Vec::new();
        for copies in groups.into_values() {
            let newest = copies.iter().max_by_key(|unit| unit.written)?;
            let (written, compiler) = (newest.written, newest.compiler);
            for unit in copies {
                let key = unit.path.strip_prefix(&self.build).ok()?;
                if unit.written < written && !unit.linked && !used.contains(key) {
                    old.push((unit.compiler == compiler, unit));
                }
            }
        }
        // Copies from a superseded toolchain are the least likely to be needed.
        old.sort_by_key(|(same, unit)| (*same, unit.written));
        Some(old.into_iter().map(|(_, unit)| unit).collect())
    }
}

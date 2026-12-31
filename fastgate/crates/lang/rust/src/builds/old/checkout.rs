//! The limit covers the checkout's whole build folder. Only a complete
//! workspace compile unit with a newer sibling can go towards it.
//! Measuring and selecting run unlocked so a Cargo build never waits for a look;
//! profile locks are taken briefly only to verify and move chosen units aside.

mod units;

use super::{Cleaned, Folder, Size, Trimmed, hold, measure, profiles, recent, removable, versions};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};
use units::Unit;

struct Candidate {
    profile: PathBuf,
    path: PathBuf,
    written: SystemTime,
    newer_path: PathBuf,
    newer_written: SystemTime,
    bytes: u64,
}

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
    let mut dirs: Vec<PathBuf> = profiles
        .iter()
        .map(|profile| profile.join("build"))
        .filter(|dir| same_disk(build, dir))
        .flat_map(|dir| versions::folders(&dir))
        .filter(|dir| same_disk(build, dir))
        .collect();
    dirs.sort();
    dirs
}

fn layout_stamp(build: &Path, profiles: &[PathBuf], packages: &[PathBuf]) -> String {
    let mut hasher = Sha256::new();
    let mut sorted_profiles = profiles.to_vec();
    sorted_profiles.sort();
    hash_dir(&mut hasher, build, build);
    for profile in &sorted_profiles {
        hash_dir(&mut hasher, build, profile);
        for sub in ["build", versions::INCREMENTAL] {
            let dir = profile.join(sub);
            if same_disk(build, &dir) {
                hash_dir(&mut hasher, build, &dir);
            }
        }
    }
    for package in packages {
        hash_dir(&mut hasher, build, package);
    }
    fastgate_base::hex::encode(&hasher.finalize()[..16])
}

fn hash_dir(hasher: &mut Sha256, root: &Path, dir: &Path) {
    let Ok(meta) = dir.symlink_metadata() else {
        return;
    };
    if let Ok(rel) = dir.strip_prefix(root) {
        hasher.update(rel.as_os_str().as_encoded_bytes());
    }
    hasher.update(b"\0");
    if let Ok(modified) = meta.modified()
        && let Ok(since) = modified.duration_since(SystemTime::UNIX_EPOCH)
    {
        hasher.update(since.as_secs().to_le_bytes());
        hasher.update(since.subsec_nanos().to_le_bytes());
    }
    hasher.update(versions::nlink(&meta).to_le_bytes());
}

fn dir_mtime(path: &Path) -> Option<SystemTime> {
    path.symlink_metadata().ok()?.modified().ok()
}

fn invoked_mtime(unit: &Path) -> Option<SystemTime> {
    dir_mtime(&unit.join("fingerprint/invoked.timestamp"))
}

fn still_older(item: &Candidate) -> bool {
    invoked_mtime(&item.path) == Some(item.written)
        && invoked_mtime(&item.newer_path) == Some(item.newer_written)
}

impl Folder {
    /// Measures the folder when its layout changed since `seen` (`None` forces a look).
    /// With `apply`, deletes leftover retired units first, even when under `limit` or unchanged.
    pub fn trim(
        &self,
        limit: u64,
        seen: Option<&str>,
        apply: bool,
        until: Option<Instant>,
    ) -> Trimmed {
        let folder = self.build.display().to_string();
        let mut out = Trimmed {
            size: Size {
                folder: folder.clone(),
                ..Size::default()
            },
            cleaned: Cleaned {
                folder,
                ..Cleaned::default()
            },
            stamp: None,
            pending_delete: false,
        };
        if limit == 0 || self.workspace.is_none() || !removable(&self.build) {
            return out;
        }
        if apply {
            self.delete(until, &mut out.cleaned);
            if out.cleaned.unfinished {
                out.pending_delete = !self.left().is_empty();
                return out;
            }
        }
        self.trim_unlocked(limit, seen, apply, until, &mut out);
        out
    }

    fn trim_unlocked(
        &self,
        limit: u64,
        seen: Option<&str>,
        apply: bool,
        until: Option<Instant>,
        out: &mut Trimmed,
    ) {
        let found = profiles(&self.build, true);
        if found.is_empty() {
            return;
        }
        let pkgs = packages(&self.build, &found);
        let current = layout_stamp(&self.build, &found, &pkgs);
        if seen.is_some_and(|prior| prior == current) {
            out.stamp = Some(current);
            return;
        }
        let Some(bytes) = measure::folder_bytes(&self.build, until) else {
            out.cleaned.unfinished = true;
            return;
        };
        out.size.bytes = bytes;
        let retired = bytes > limit && self.select(pkgs, limit, apply, until, out);
        if retired {
            self.delete(until, &mut out.cleaned);
            out.pending_delete = !self.left().is_empty();
        }
        if !out.cleaned.busy && !out.cleaned.unfinished && !out.pending_delete {
            let after_profiles = profiles(&self.build, true);
            let after_pkgs = packages(&self.build, &after_profiles);
            out.stamp = Some(layout_stamp(&self.build, &after_profiles, &after_pkgs));
        }
    }

    fn select(
        &self,
        packages: Vec<PathBuf>,
        limit: u64,
        apply: bool,
        until: Option<Instant>,
        out: &mut Trimmed,
    ) -> bool {
        let guard_dir = crate::stale_guard::store_dir(&self.build);
        let guard_mtime = dir_mtime(&guard_dir);
        let Some(used) = recent::read(&self.build, false) else {
            if apply {
                let _ = recent::read(&self.build, true);
            }
            out.cleaned.unfinished = true;
            return false;
        };
        let Some(copies) = self.copies(packages, used, until) else {
            out.cleaned.unfinished = true;
            return false;
        };
        let mut chosen = Vec::new();
        for unit in copies {
            if out.size.bytes.saturating_sub(out.size.old_bytes) <= limit - limit / 5 {
                break;
            }
            out.size.old_bytes += unit.bytes;
            chosen.push(unit);
        }
        out.size.old_versions = chosen.len();
        if !apply || chosen.is_empty() {
            return false;
        }
        let moved = self.retire_chosen(chosen, &guard_dir, guard_mtime, out);
        let _ = recent::read(&self.build, true);
        moved
    }

    fn retire_chosen(
        &self,
        chosen: Vec<Candidate>,
        guard_dir: &Path,
        guard_mtime: Option<SystemTime>,
        out: &mut Trimmed,
    ) -> bool {
        if !self.make_aside() {
            out.cleaned
                .failed
                .push(format!("could not use {}", self.aside().display()));
            return false;
        }
        let Some(batch) = self.make_batch() else {
            return false;
        };
        let mut by_profile = BTreeMap::<PathBuf, Vec<Candidate>>::new();
        for item in chosen {
            by_profile
                .entry(item.profile.clone())
                .or_default()
                .push(item);
        }
        let mut index = 0usize;
        for (profile, items) in by_profile {
            index = self.retire_profile(
                &profile,
                items,
                (&batch, guard_dir, guard_mtime),
                index,
                out,
            );
        }
        if index == 0 {
            let _ = fs::remove_dir(&batch);
        }
        index > 0
    }

    fn retire_profile(
        &self,
        profile: &Path,
        items: Vec<Candidate>,
        context: (&Path, &Path, Option<SystemTime>),
        mut index: usize,
        out: &mut Trimmed,
    ) -> usize {
        let (batch, guard_dir, guard_mtime) = context;
        let Some(_held) = hold(profile) else {
            out.cleaned.busy = true;
            return index;
        };
        if dir_mtime(guard_dir) != guard_mtime {
            out.cleaned.busy = true;
            return index;
        }
        for item in items {
            if !still_older(&item) {
                out.cleaned.busy = true;
                continue;
            }
            if fs::rename(&item.path, batch.join(index.to_string())).is_ok() {
                index += 1;
            }
        }
        index
    }

    fn copies(
        &self,
        packages: Vec<PathBuf>,
        used: BTreeSet<PathBuf>,
        until: Option<Instant>,
    ) -> Option<Vec<Candidate>> {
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
    ) -> Option<Vec<Candidate>> {
        let now = SystemTime::now();
        if groups.values().flatten().any(|unit| unit.written > now) {
            return Some(Vec::new());
        }
        let mut old = Vec::new();
        for copies in groups.into_values() {
            let (newer_path, written, compiler) = {
                let newest = copies.iter().max_by_key(|unit| unit.written)?;
                (newest.path.clone(), newest.written, newest.compiler)
            };
            for unit in copies {
                let key = unit.path.strip_prefix(&self.build).ok()?;
                if unit.written < written && !unit.linked && !used.contains(key) {
                    let profile = unit.path.parent()?.parent()?.parent()?.to_owned();
                    old.push((
                        unit.compiler == compiler,
                        unit.written,
                        Candidate {
                            profile,
                            path: unit.path,
                            written: unit.written,
                            newer_path: newer_path.clone(),
                            newer_written: written,
                            bytes: unit.bytes,
                        },
                    ));
                }
            }
        }
        // Copies from a superseded toolchain are the least likely to be needed.
        old.sort_by_key(|(same, written, _)| (*same, *written));
        Some(old.into_iter().map(|(_, _, item)| item).collect())
    }
}

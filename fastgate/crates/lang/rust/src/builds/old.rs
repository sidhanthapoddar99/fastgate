//! Cleans old Cargo units and incremental versions in build folders.
//!
//! Nothing goes while a build may use it. Cargo holds its locks on a profile's folder for a whole
//! build, so the cleanup takes the same locks, never waits for them, and leaves the profile for the
//! next time when one is held. It leaves alone every folder that does not look as Cargo makes it.
//! A version is first moved aside under the locks, at once, and deleted after them.

mod checkout;
pub(crate) mod days;
pub(crate) mod recent;
mod scan;
mod versions;

use super::lane::{self, Lanes};
use super::{cargo_config, native_settings, workspace};
use crate::clippy;
use fastgate_base::fs::flock::FileLock;
use fastgate_base::fs::upkeep::{self, bytes};
use fastgate_base::fs::{atomic, file, regular};
use fastgate_base::ignored::{CACHE_TAG, CARGO_LOCKS};
use fastgate_base::time::now_ms;
use fastgate_workspace::config::Run;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a folder stays as it is after a cleanup that ended.
const AGAIN: Duration = Duration::from_secs(24 * 60 * 60);
/// What the tag says that Cargo writes into every build folder it makes.
const TAG_STARTS: &str = "Signature: 8a477f597d28d172789f06886806bc55\n";
const TAG_OF_CARGO: &str = "created by cargo";
/// The folder that holds what was moved aside and is not deleted yet.
const ASIDE: &str = ".fastgate-old-builds";
/// The file there whose time says when the last cleanup ended.
const ENDED: &str = "ended";

/// Which versions are old: those no build wrote for `after_days` days, on at least as many later
/// days of building, up to two, so that a weekend makes nothing old; never the `keep` newest of a
/// crate. In five checkouts that were built in all day, up to one version in six was built again
/// after a day without a build, and at most one in twenty after two. One round of `build`,
/// `check` and `clippy`, each also for the tests, makes six versions of a crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    /// At least 1; a cleanup that is off is never started.
    pub after_days: u32,
    pub keep: u32,
}

/// One of Cargo's build folders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    build: PathBuf,
    /// Only a checkout can lose duplicate units to its size limit.
    workspace: Option<PathBuf>,
    /// The build lane whose folder it is.
    lane: Option<PathBuf>,
}

/// What one build folder holds in incremental versions and shared Cargo units.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Size {
    pub folder: String,
    pub bytes: u64,
    pub versions: usize,
    /// What a cleanup would remove now, with what an earlier one left.
    pub old_bytes: u64,
    pub old_versions: usize,
}

/// What a cleanup did.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Cleaned {
    pub folder: String,
    pub bytes: u64,
    pub versions: usize,
    /// Whether a build held a profile's folder, so that its old versions stayed.
    pub busy: bool,
    /// Whether the time was over before everything was deleted.
    pub unfinished: bool,
    /// What could not be removed, and why.
    #[serde(skip)]
    pub failed: Vec<String>,
}

const HELPERS: &str = "fastgate-bins";
const MARKER: &str = ".fastgate-helper";
const WEEK: Duration = Duration::from_secs(7 * 24 * 3600);

/// Publish before Cargo takes its locks. Only claim a folder we created.
/// An interrupted first write leaves an unmarked folder that cleanup skips.
pub(crate) fn helper_folder(root: &Path, key: &str) -> fastgate_diag::Result<PathBuf> {
    let parent = root.join(HELPERS);
    let _ = atomic::create_dir(&parent)?;
    let dir = parent.join(key);
    if atomic::private_dir_builder().create(&dir).is_ok() || helper_age(&dir).is_some() {
        atomic::write_unflushed(&dir.join(MARKER), key.as_bytes())?;
    }
    Ok(dir)
}

fn helper_age(dir: &Path) -> Option<Duration> {
    let key = dir.file_name()?.to_str()?;
    if !upkeep::is_key(key, 32) || !versions::is_folder(dir) {
        return None;
    }
    let marker = regular::open(&dir.join(MARKER)).ok()??;
    let when = marker.metadata().ok()?.modified().ok()?;
    (regular::read_from(marker, 32).ok()? == key.as_bytes())
        .then(|| when.elapsed().unwrap_or_default())
}

/// The build folders that `runs` of the checkout at `root` use and that lie in the checkout.
pub fn of_checkout<'a>(root: &Path, runs: impl IntoIterator<Item = &'a Run>) -> Vec<Folder> {
    let mut found = Vec::new();
    for run in runs {
        if let Some((manifest, explicit)) = native_settings(run) {
            let cwd = run.cwd.as_deref().unwrap_or(root);
            found.extend(of_workspace(root, (cwd, manifest, explicit), &run.env));
        }
    }
    found.sort_by(|one, other| one.build.cmp(&other.build));
    found.dedup();
    found
}

/// The build folders of the Cargo workspace that `dir` is in and that lie in that workspace.
pub fn around(dir: &Path) -> Vec<Folder> {
    let manifest = |dir: &&Path| dir.join("Cargo.toml").is_file();
    let Some(package) = dir.ancestors().find(manifest) else {
        return Vec::new();
    };
    workspace(package, "Cargo.toml").map_or_else(
        |_| Vec::new(),
        |root| of_workspace(&root, (package, "Cargo.toml", None), &BTreeMap::new()),
    )
}

fn of_workspace(
    root: &Path,
    (cwd, manifest, explicit): (&Path, &str, Option<&str>),
    env: &BTreeMap<String, String>,
) -> Vec<Folder> {
    let Ok(workspace) = workspace(cwd, manifest) else {
        return Vec::new();
    };
    let paths = cargo_config::Config::read(cwd, env)
        .and_then(|config| config.build_paths(cwd, &workspace, explicit));
    let Ok(root) = fastgate_base::path::canonical(root) else {
        return Vec::new();
    };
    // A path with a link in it has another real path.
    let inside = |path: &PathBuf| {
        workspace.starts_with(&root)
            && path != &root
            && path.starts_with(&root)
            && fastgate_base::path::canonical(path).as_ref().ok() == Some(path)
            && checkout::same_disk(&root, path)
    };
    let paths = paths.unwrap_or_default().into_iter().filter(inside);
    paths
        .map(|build| Folder {
            build,
            workspace: Some(workspace.clone()),
            lane: None,
        })
        .collect()
}

/// The build folders of a project's lanes.
pub fn of_lanes(lanes: &Lanes) -> Vec<Folder> {
    let folder = |lane: PathBuf| Folder {
        build: lane::build_dir(&lane),
        lane: Some(lane),
        workspace: None,
    };
    lanes.dirs().into_iter().map(folder).collect()
}

/// The build folders of the Clippy units in a project's lint `cache`, each below the folder of its
/// checkout. Those of an older fastgate beside them are left alone, because a change there would
/// look like a use, and they go when nobody used them.
pub fn of_lints(cache: &Path) -> Vec<Folder> {
    let mut dirs = upkeep::folders(cache);
    dirs.retain(|dir| !upkeep::is_left(dir) && !starts(dir, b"rust-"));
    let below = dirs.iter().flat_map(|dir| upkeep::folders(dir));
    let units = below.filter(|dir| starts(dir, b"rust-"));
    units
        .map(|build| Folder {
            build,
            workspace: None,
            lane: None,
        })
        .collect()
}

fn starts(dir: &Path, with: &[u8]) -> bool {
    let name = dir.file_name().unwrap_or_default();
    name.as_encoded_bytes().starts_with(with)
}

impl Folder {
    /// Beside a lane's build folder, because a lane that changes hands clears what is in it.
    fn aside(&self) -> PathBuf {
        self.lane.as_ref().unwrap_or(&self.build).join(ASIDE)
    }

    /// Whether a day is over since the last cleanup here that ended.
    pub fn due(&self) -> bool {
        let ended = fs::symlink_metadata(self.aside().join(ENDED));
        let ended = ended.and_then(|meta| meta.modified());
        let age = ended.map(|ended| ended.elapsed().unwrap_or_default());
        age.map_or(true, |age| age >= AGAIN)
    }

    /// What is there now. It takes no lock and changes nothing.
    pub fn size(&self, rule: Rule) -> Size {
        let mut size = Size {
            folder: self.build.display().to_string(),
            ..Size::default()
        };
        for profile in self.profiles() {
            let scan = self.scan(&profile, rule, false);
            size.versions += scan.all.len();
            size.old_versions += scan.old.len();
            let old: std::collections::BTreeSet<_> = scan.old.into_iter().collect();
            for path in scan.all {
                let here = bytes(&path);
                size.bytes += here;
                if old.contains(&path) {
                    size.old_bytes += here;
                }
            }
        }
        let left = self.left();
        size.old_versions += left.len();
        size.old_bytes += left.iter().map(|path| bytes(path)).sum::<u64>();
        size
    }

    /// Removes the old versions, and what an earlier cleanup left, until `until` at most.
    pub fn clean(&self, until: Option<Instant>, rule: Rule) -> Cleaned {
        let mut cleaned = Cleaned {
            folder: self.build.display().to_string(),
            ..Cleaned::default()
        };
        let profiles = self.profiles();
        if profiles.is_empty() || !self.make_aside() {
            return cleaned;
        }
        self.delete(until, &mut cleaned);
        if !cleaned.unfinished {
            for (number, profile) in profiles.iter().enumerate() {
                cleaned.busy |= !self.move_aside(profile, number, rule);
            }
            self.delete(until, &mut cleaned);
        }
        if !cleaned.busy && !cleaned.unfinished {
            let ended = self.aside().join(ENDED);
            // A new file, so that a link with this name is replaced and not written through.
            let _ = fs::remove_file(&ended);
            let _ = File::create_new(&ended);
        }
        cleaned
    }

    /// The folders of the profiles that Cargo built here, and in each folder below that a Clippy
    /// unit for another system has for itself.
    fn profiles(&self) -> Vec<PathBuf> {
        if !removable(&self.build) {
            return Vec::new();
        }
        let mut builds = versions::folders(&self.build);
        builds.retain(|dir| clippy::is_own(dir));
        builds.push(self.build.clone());
        let mut all: Vec<_> = builds.iter().flat_map(|build| profiles(build)).collect();
        let helpers = self.build.join(HELPERS);
        if versions::is_folder(&helpers) {
            let idle = |dir: &PathBuf| helper_age(dir).is_some_and(|age| age > WEEK);
            all.extend(versions::folders(&helpers).into_iter().filter(idle));
        }
        all
    }

    /// Makes the folder for what is moved aside. No when something else has its name.
    fn make_aside(&self) -> bool {
        let aside = self.aside();
        let _ = fs::create_dir(&aside);
        versions::is_folder(&aside) && checkout::same_disk(&self.build, &aside)
    }

    /// Moves a profile's old versions aside, or says no when a build holds the profile or the lane.
    fn move_aside(&self, profile: &Path, number: usize, rule: Rule) -> bool {
        let lane = self.lane.as_deref().map(hold_lane);
        if lane.as_ref().is_some_and(Option::is_none) {
            return false;
        }
        let Some(_held) = hold(profile) else {
            return false;
        };
        let old = self.scan(profile, rule, true).old;
        self.retire(old, number);
        true
    }

    fn retire(&self, old: Vec<PathBuf>, number: usize) {
        let batch = self.aside().join(format!("{}-{number}", now_ms()));
        if !old.is_empty() && fs::create_dir(&batch).is_ok() {
            for (index, path) in old.into_iter().enumerate() {
                // One that cannot be moved stays, and the next cleanup finds it again.
                let _ = fs::rename(path, batch.join(index.to_string()));
            }
        }
    }

    /// What was moved aside and is still there.
    fn batches(&self) -> Vec<PathBuf> {
        let aside = self.aside();
        if !checkout::same_disk(&self.build, &aside) {
            return Vec::new();
        }
        let batch = |dir: &PathBuf| {
            let name = dir.file_name()?.to_str()?;
            let (time, index) = name.split_once('-')?;
            time.parse::<u64>().ok()?;
            index.parse::<usize>().ok()?;
            checkout::same_disk(&aside, dir).then_some(())
        };
        versions::folders(&aside)
            .into_iter()
            .filter(|it| batch(it).is_some())
            .collect()
    }

    fn left(&self) -> Vec<PathBuf> {
        let batches = self.batches();
        batches
            .iter()
            .flat_map(|it| versions::folders(it))
            .filter(|path| {
                let name = path.file_name().and_then(|name| name.to_str());
                name.is_some_and(|name| {
                    name.parse::<usize>().is_ok() || versions::krate(name).is_some()
                }) && checkout::same_disk(&self.build, path)
            })
            .collect()
    }

    /// Deletes what was moved aside, one version after the other, until `until`.
    fn delete(&self, until: Option<Instant>, cleaned: &mut Cleaned) {
        for version in self.left() {
            if until.is_some_and(|until| Instant::now() >= until) {
                cleaned.unfinished = true;
                return;
            }
            let Some(size) = checkout::measure(&version, None, true) else {
                cleaned
                    .failed
                    .push(format!("could not measure {}", version.display()));
                continue;
            };
            match lane::search::remove(&version) {
                Ok(()) => {
                    cleaned.bytes += size;
                    cleaned.versions += 1;
                }
                Err(why) => cleaned.failed.push(why),
            }
        }
        for batch in self.batches() {
            let _ = fs::remove_dir(batch);
        }
    }
}

/// The folders of the profiles that Cargo built in `build`, when this is a folder of Cargo's.
fn profiles(build: &Path) -> Vec<PathBuf> {
    if !of_cargo(build) {
        return Vec::new();
    }
    let is_profile = |dir: &PathBuf| {
        checkout::same_disk(build, dir)
            && checkout::same_disk(dir, &dir.join(versions::INCREMENTAL))
            && !locks(dir).is_empty()
    };
    let mut first = versions::folders(build);
    first.retain(|dir| checkout::same_disk(build, dir) && !clippy::is_own(dir));
    // A build for another system has its profiles one folder deeper.
    let second = first.iter().flat_map(|dir| versions::folders(dir));
    let mut all: Vec<PathBuf> = second.chain(first.iter().cloned()).collect();
    all.retain(is_profile);
    all
}

/// A cleanup ends its own lock even if a concurrent fork still has a copy.
/// Only the lock held by a build should outlive its owner.
fn hold_lane(dir: &Path) -> Option<FileLock> {
    upkeep::locked(dir).ok()?.map(FileLock::from_locked)
}

/// Holds the profile's folder as a build does, or says that a build has it. The caller saw a lock
/// file there. One that cannot be opened counts as held.
fn hold(profile: &Path) -> Option<Vec<FileLock>> {
    let lock = |path: PathBuf| FileLock::try_exclusive(regular::open(&path).ok()??).ok();
    if helper_age(profile).is_some() {
        // A final profile lies directly below the helper folder or its target triple.
        let dirs = versions::folders(profile);
        let nested = dirs.iter().flat_map(|dir| versions::folders(dir));
        let profiles = dirs.iter().cloned().chain(nested);
        let nested = profiles.flat_map(|dir| locks(&dir));
        return locks(profile).into_iter().chain(nested).map(lock).collect();
    }
    let paths = locks(profile);
    if paths.is_empty() {
        return None;
    }
    paths.into_iter().map(lock).collect()
}

/// The profile's lock files. A folder without one is not one that a known Cargo builds in.
fn locks(profile: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for name in CARGO_LOCKS.into_iter().chain([".cargo-artifact-lock"]) {
        let path = profile.join(name);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() && !file::has_other_names(&meta) => paths.push(path),
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Vec::new(),
        }
    }
    if paths
        .first()
        .is_some_and(|p| p.ends_with(".cargo-artifact-lock"))
    {
        return Vec::new();
    }
    paths
}

/// Whether Cargo builds in the folder, as its own mark there says, or fastgate's. Cargo marks only a
/// folder that it made itself, and one that fastgate 0.7.2 or older made for it has no mark.
fn of_cargo(build: &Path) -> bool {
    if crate::stale_guard::has_records(build) {
        return true;
    }
    let tag = fastgate_base::fs::regular::read(&build.join(CACHE_TAG), 4096);
    let tag = tag.ok().flatten().unwrap_or_default();
    let tag = String::from_utf8_lossy(&tag);
    tag.starts_with(TAG_STARTS) && tag.contains(TAG_OF_CARGO)
}

/// Cargo skips locking on network filesystems.
pub const CLEANS: bool = cfg!(any(target_os = "linux", target_os = "macos"));

fn removable(build: &Path) -> bool {
    CLEANS && versions::is_folder(build) && fastgate_queue::machine::prove_local(build).is_ok()
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;

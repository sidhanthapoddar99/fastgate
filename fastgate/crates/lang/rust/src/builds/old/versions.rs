//! The versions in one profile's incremental folder: which there are, when a build last wrote each,
//! and which of them are old.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};

pub(super) const INCREMENTAL: &str = "incremental";
const HOUR_MS: u64 = 60 * 60 * 1000;
const DAY_MS: u64 = 24 * HOUR_MS;
/// How long no build may have written a version before it is old. In five checkouts that were built
/// in all day, up to one version in six was built again after a day without a build, and at most
/// one in twenty after two.
const IDLE_MS: u64 = 48 * HOUR_MS;
/// On how many later days the profile was built in, so that a weekend makes nothing old.
const LATER_DAYS: usize = 2;
/// How many versions of one crate stay whatever their age. One round of `build`, `check` and
/// `clippy`, each also for the tests, makes six.
const STAY: usize = 8;
/// How long the hash is at the end of a version's name.
const HASH: usize = 13;
/// How every name starts in a version's folder.
const SESSION: &str = "s-";

/// The folder of one version of one crate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Version {
    pub path: PathBuf,
    pub name: String,
    /// The crate, and in a lane the checkout it was built for.
    pub of: (Option<String>, String),
    /// When a build last wrote it, in milliseconds of Unix time.
    pub written: u64,
}

impl Version {
    pub(super) fn bytes(&self) -> u64 {
        super::bytes(&self.path)
    }
}

/// The versions in `profile`. What does not look like one is left out.
pub(super) fn read(profile: &Path, owner: &dyn Fn(&Path) -> Option<String>) -> Vec<Version> {
    let incremental = profile.join(INCREMENTAL);
    let device = |path: &Path| Some(device(&fs::symlink_metadata(path).ok()?));
    let here = device(profile);
    let version = |path: PathBuf| {
        let name = path.file_name()?.to_str()?.to_owned();
        let of = (owner(&path), krate(&name)?.to_owned());
        let same_disk = here.is_some() && device(&path) == here;
        let written = same_disk.then(|| written(&path)).flatten()?;
        Some(Version {
            path,
            name,
            of,
            written,
        })
    };
    let there = is_folder(&incremental).then(|| folders(&incremental));
    there.into_iter().flatten().filter_map(version).collect()
}

/// The versions that no build needs soon, as far as their times tell. The times say when a build
/// wrote a version and not when one read it, but a compiler that reads a version also writes it.
pub(super) fn old(mut versions: Vec<Version>, now: u64) -> Vec<Version> {
    let day = |version: &Version| version.written / DAY_MS;
    let days: BTreeSet<u64> = versions.iter().map(day).collect();
    versions.sort_by_key(|version| std::cmp::Reverse(version.written));
    let mut newer: BTreeMap<(Option<String>, String), usize> = BTreeMap::new();
    let is_old = |version: &Version| {
        let newer = newer.entry(version.of.clone()).or_default();
        *newer += 1;
        let since = |other: &&u64| **other > day(version) && **other <= now / DAY_MS;
        let later = days.iter().filter(since).count();
        *newer > STAY && now.saturating_sub(version.written) >= IDLE_MS && later >= LATER_DAYS
    };
    versions.retain(is_old);
    versions
}

/// The crate in the name of a version, `<crate>-<hash>`.
fn krate(name: &str) -> Option<&str> {
    let (krate, hash) = name.rsplit_once('-')?;
    let of_hash = |byte: u8| byte.is_ascii_digit() || byte.is_ascii_lowercase();
    let of_crate = |letter: char| letter.is_alphanumeric() || letter == '_';
    let fits = hash.len() == HASH && hash.bytes().all(of_hash);
    (fits && !krate.is_empty() && krate.chars().all(of_crate)).then_some(krate)
}

/// When a compiler last wrote the version at `path`, or `None` when something else is in it. Each
/// compile makes a new folder there for its session, which changes the time of `path` too.
fn written(path: &Path) -> Option<u64> {
    let time = |meta: &Metadata| super::unix_ms(meta.modified().ok()?);
    let mut last = time(&fs::symlink_metadata(path).ok()?)?;
    for entry in fs::read_dir(path).ok()? {
        let entry = entry.ok()?;
        if !entry.file_name().to_str()?.starts_with(SESSION) {
            return None;
        }
        last = last.max(time(&entry.metadata().ok()?)?);
    }
    Some(last)
}

/// The real folders in `dir`, and none for a link.
pub(super) fn folders(dir: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let folder = |entry: &fs::DirEntry| entry.file_type().is_ok_and(|kind| kind.is_dir());
    entries.filter(folder).map(|entry| entry.path()).collect()
}

pub(super) fn is_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

#[cfg(unix)]
fn device(meta: &Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::dev(meta)
}

#[cfg(not(unix))]
fn device(_: &Metadata) -> u64 {
    0
}

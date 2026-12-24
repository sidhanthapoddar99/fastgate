//! Apply just the pass limit once the starter has written the result.
//! Writers and repair share the ordinary lock with lookups and serialize on the counter.
//! Removal takes the exclusive ordinary lock, for one pass at a time.

use super::{LockMode, with_ordinary};
use crate::ordinary::{Results, clean_marks, only_copy};
use fastgate_base::fs::{atomic, file, inspect::Identity, size};
use fastgate_store::{Home, ProjectId};
use std::ffi::OsString;
use std::path::Path;
use std::{fs, io};

const COUNT: &str = ".passes";

/// What the name of a pass starts with, and that of a list of the cases of passes.
pub(crate) const PASS: &str = "pass-";
pub(crate) const NAMES: &str = "names-";

pub(crate) fn pass(name: &str) -> bool {
    kept(name, PASS)
}

/// Whether the limit for passes counts the file `name`.
pub(crate) fn counts(name: &str) -> bool {
    pass(name) || kept(name, NAMES)
}

fn kept(name: &str, start: &str) -> bool {
    name.strip_prefix(start)
        .and_then(|name| name.strip_suffix(".json"))
        .is_some_and(super::digest)
}

/// Publish or replace one sealed pass under the same lock as the size delta.
pub(crate) fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    #[cfg(test)]
    super::full::refuse()?;
    let counter = path.with_file_name(COUNT);
    let _writing = size::lock(&counter)?;
    let old = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !file::is_link(&meta) => meta.len(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
        _ => return Err(io::Error::other("cannot account for the previous pass")),
    };
    // Charge growth before publication and shrinkage after it. A killed
    // writer can only overestimate, which the eviction walk corrects.
    let delta = i64::try_from(bytes.len() as i128 - i128::from(old)).map_err(io::Error::other)?;
    if delta > 0 {
        size::add(&counter, delta);
    }
    atomic::write_unflushed(path, bytes)
        .map_err(io::Error::other)
        .inspect_err(|_| size::forget(&counter))?;
    if delta < 0 {
        size::add(&counter, delta);
    }
    Ok(())
}

pub(crate) fn removed(folder: &Path, len: u64) {
    let counter = folder.join(COUNT);
    match i64::try_from(len) {
        Ok(bytes) => size::add(&counter, -bytes),
        Err(_) => size::forget(&counter),
    }
}

/// A busy store can wait for the next run. Never create an empty results store.
pub fn trim_passes(home: &Home, project: &ProjectId, limit: u64) -> io::Result<()> {
    let Ok(folder) = Results::existing_folder(home, project) else {
        return Ok(());
    };
    let counter = folder.join(COUNT);
    // Lookups go on during the walk, which is long over thousands of passes.
    let over = with_ordinary(&counter, LockMode::Shared, |counter| over(counter, limit))??;
    if let Some(passes) = over {
        evict(&counter, passes, limit)?;
    }
    clean_marks(&folder)
}

/// The stored passes, when they hold more than `limit` bytes. The caller shares the ordinary lock,
/// so nobody removes a pass, and the counter's lock keeps every writer of one out.
fn over(counter: &Path, limit: u64) -> io::Result<Option<Vec<(OsString, Identity)>>> {
    let _counting = size::lock(counter)?;
    if size::fold(counter)?.is_some_and(|bytes| bytes <= limit) {
        return Ok(None);
    }
    let passes = inventory(counter.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let bytes = held(&passes);
    size::set(counter, bytes)?;
    Ok((bytes > limit).then_some(passes))
}

fn held(passes: &[(OsString, Identity)]) -> u64 {
    passes.iter().map(|(_, id)| id.size()).sum()
}

/// Removes the oldest of `passes` until a tenth of `limit` is free. Each removal takes the lock for
/// itself, so a lookup waits for one file at most.
fn evict(counter: &Path, mut passes: Vec<(OsString, Identity)>, limit: u64) -> io::Result<()> {
    let mut bytes = held(&passes);
    passes.sort_unstable_by(|(a, x), (b, y)| x.modified().cmp(&y.modified()).then(a.cmp(b)));
    let keep = limit - limit.div_ceil(10);
    for (name, id) in passes {
        if bytes <= keep {
            break;
        }
        let path = counter.with_file_name(name);
        let gone = with_ordinary(&path, LockMode::TryExclusive, |path| {
            match Identity::of_plain_file(path) {
                Some(now) if now == id && only_copy(path) => Ok(false),
                Some(now) if now == id => {
                    fs::remove_file(path)?;
                    removed(path.parent().ok_or(io::ErrorKind::InvalidInput)?, id.size());
                    Ok::<_, io::Error>(true)
                }
                // Another run made it anew.
                Some(_) => Ok(false),
                // Another clean-up was faster.
                None => Ok(true),
            }
        })??;
        if gone {
            bytes -= id.size();
        }
    }
    Ok(())
}

fn inventory(dir: &Path) -> io::Result<Vec<(OsString, Identity)>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_name().to_str().is_some_and(counts) {
            continue;
        }
        let meta = entry.metadata()?;
        if meta.is_file() && !file::is_link(&meta) {
            let path = entry.path();
            let id = Identity::from_path(&path, &meta)?;
            entries.push((entry.file_name(), id));
        }
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_store::{CacheShare, ProjectId};

    #[test]
    fn a_count_rebuilds_on_damage_and_a_busy_store_waits() {
        let tmp = tempfile::tempdir().unwrap();
        let home = Home::fixture(tmp.path());
        let project = ProjectId::explicit("records").unwrap();
        let (dir, _) = home.cache_dir(CacheShare::Results, &project).unwrap();
        let folder = dir.join(crate::maintenance::ORDINARY);
        fs::create_dir(&folder).unwrap();
        let counter = folder.join(COUNT);
        let path = folder.join(format!("pass-{}.json", "b".repeat(64)));
        fs::write(&path, [0; 30]).unwrap();
        trim_passes(&home, &project, 40).unwrap();
        assert_eq!(size::read(&counter), Some(30));
        fs::write(folder.join(".passes.size"), b"damaged").unwrap();
        with_ordinary(&path, LockMode::Shared, |_| {
            assert!(trim_passes(&home, &project, 20).is_err());
            assert!(path.exists());
            // The walk shares the store, so only the removal waits.
            assert_eq!(size::read(&counter), Some(30));
        })
        .unwrap();
        trim_passes(&home, &project, 20).unwrap();
        trim_passes(&home, &project, 20).unwrap();
        assert_eq!(size::read(&counter), Some(0));
        assert!(!path.exists());
    }

    /// Two runs can end at once, and each cleans by a look of its own.
    #[test]
    fn a_second_clean_up_counts_what_the_first_removed_and_keeps_what_came_anew() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let counter = dir.join(COUNT);
        let name = |of: &str| dir.join(format!("pass-{}.json", of.repeat(64)));
        for (age, of) in ["d", "c", "b", "a"].into_iter().enumerate() {
            fs::write(name(of), [0; 30]).unwrap();
            let then = std::time::SystemTime::now() - std::time::Duration::from_secs(age as u64);
            let file = fs::File::options().write(true).open(name(of)).unwrap();
            file.set_modified(then).unwrap();
        }
        // The oldest is `a`. A hundred bytes keep ninety, so one pass goes.
        let look = || over(&counter, 100).unwrap().unwrap();
        let (first, second) = (look(), look());
        evict(&counter, first, 100).unwrap();
        evict(&counter, second, 100).unwrap();
        let there = || ["a", "b", "c", "d"].map(|of| name(of).exists());
        assert_eq!(there(), [false, true, true, true]);
        assert_eq!(size::fold(&counter).unwrap(), Some(90));

        let old = over(&counter, 80).unwrap().unwrap();
        fs::write(name("b"), [0; 31]).unwrap();
        evict(&counter, old, 80).unwrap();
        assert_eq!(there(), [false, true, false, true]);
    }

    #[test]
    fn concurrent_replacements_charge_the_last_size_and_allow_lookups() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let counter = dir.join(COUNT);
        let pass = dir.join(format!("pass-{}.json", "a".repeat(64)));
        size::set(&counter, 0).unwrap();
        with_ordinary(&pass, LockMode::Shared, |_| {
            std::thread::scope(|scope| {
                let path = &pass;
                for len in [80, 160, 240, 320] {
                    scope.spawn(move || {
                        with_ordinary(path, LockMode::Shared, |locked| {
                            write(locked, &vec![0; len])
                        })
                        .unwrap()
                        .unwrap();
                    });
                }
            });
        })
        .unwrap();
        assert_eq!(
            size::fold(&counter).unwrap(),
            Some(fs::metadata(pass).unwrap().len())
        );
    }
}

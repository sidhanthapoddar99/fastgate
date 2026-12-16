//! Apply just the pass limit once the starter has written the result.
//! Writers share the ordinary lock with lookups and serialize on the counter.
//! Removal and repair take the exclusive ordinary lock.

use super::{LockMode, with_ordinary};
use crate::ordinary::Results;
use fastgate_base::fs::{atomic, file, inspect::Identity, size};
use fastgate_store::{Home, ProjectId};
use std::path::{Path, PathBuf};
use std::{fs, io};

const COUNT: &str = ".passes";

pub(crate) fn pass(name: &str) -> bool {
    name.strip_prefix("pass-")
        .and_then(|name| name.strip_suffix(".json"))
        .is_some_and(super::digest)
}

/// Publish or replace one sealed pass under the same lock as the size delta.
pub(crate) fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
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
    with_ordinary(&folder.join(COUNT), LockMode::TryExclusive, |counter| {
        trim(counter, limit)
    })?
}

fn trim(counter: &Path, limit: u64) -> io::Result<()> {
    if size::fold(counter)?.is_some_and(|bytes| bytes <= limit) {
        return Ok(());
    }
    let dir = counter.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut entries = inventory(dir)?;
    let mut bytes: u64 = entries.iter().map(|(_, id)| id.size()).sum();
    if bytes > limit {
        entries.sort_unstable_by(|(a, x), (b, y)| x.modified().cmp(&y.modified()).then(a.cmp(b)));
        let keep = limit - limit.div_ceil(10);
        for (path, id) in entries {
            if bytes <= keep {
                break;
            }
            if Identity::of_plain_file(&path).as_ref() == Some(&id) {
                fs::remove_file(path)?;
                bytes -= id.size();
            }
        }
    }
    size::set(counter, bytes)
}

fn inventory(dir: &Path) -> io::Result<Vec<(PathBuf, Identity)>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_name().to_str().is_some_and(pass) {
            continue;
        }
        let meta = entry.metadata()?;
        if meta.is_file() && !file::is_link(&meta) {
            let path = entry.path();
            let id = Identity::from_path(&path, &meta)?;
            entries.push((path, id));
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
        })
        .unwrap();
        trim_passes(&home, &project, 20).unwrap();
        assert_eq!(size::read(&counter), Some(0));
        assert!(!path.exists());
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

//! How many bytes a folder holds: [`allocated`] walks it, and a store's count is kept as its files
//! come and go, so a run checks the store's cap without a walk.
//!
//! Beside the store `<dir>`, outside the files the count covers: `<dir>.size` holds the count as the
//! last fold left it, and each change to the store appends its bytes, more or fewer, to
//! `<dir>.size.add`, which the next fold adds in under `<dir>.size.lock`. Every record carries a
//! check of its own bytes, so a torn or zeroed one makes the count unknown, and an unknown count is
//! found again by a walk. A change whose record is lost drops the count for the same reason.

use super::{atomic, flock, regular};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// The count, then its bitwise complement, both little-endian.
const RECORD: usize = 16;

/// Adds `bytes` to the count of the store `dir`. One that cannot be recorded drops the count.
pub fn add(dir: &Path, bytes: i64) {
    if bytes == 0 {
        return;
    }
    let file = append(&beside(dir, "size.add"));
    if file
        .and_then(|mut file| file.write_all(&encode(bytes)))
        .is_err()
    {
        forget(dir);
    }
}

fn append(path: &Path) -> io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    let file = super::file::no_follow(&mut options, true).open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || super::file::is_link(&meta) {
        return Err(io::Error::other("the byte counter requires a regular file"));
    }
    Ok(file)
}

/// The count of the store `dir` as the last fold left it, `None` when there is none to trust.
pub fn read(dir: &Path) -> Option<u64> {
    let bytes = regular::read(&beside(dir, "size"), RECORD).ok()??;
    let record: &[u8; RECORD] = bytes.as_slice().try_into().ok()?;
    u64::try_from(decode(record)?).ok()
}

/// Sets the count of the store `dir`, found by a walk.
pub fn set(dir: &Path, bytes: u64) -> io::Result<()> {
    let bytes = i64::try_from(bytes).map_err(io::Error::other)?;
    let written = atomic::write_unflushed(&beside(dir, "size"), &encode(bytes));
    written.map_err(|why| io::Error::other(why.cause))
}

/// Drops the count, so the next fold finds it again by a walk.
pub fn forget(dir: &Path) {
    for name in ["size", "size.add", "size.folding"] {
        let _ = fs::remove_file(beside(dir, name));
    }
}

/// The bytes the tree at `root` allocates on its own filesystem. A hard link counts once, and a
/// link is never followed.
#[cfg(unix)]
pub fn allocated(root: &Path) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    let root_meta = root.symlink_metadata()?;
    let device = root_meta.dev();
    let mut bytes = 0u64;
    let mut pending = vec![(root.to_path_buf(), root_meta)];
    let mut seen = std::collections::BTreeSet::new();
    while let Some((path, meta)) = pending.pop() {
        if meta.dev() != device || !seen.insert(meta.ino()) {
            continue;
        }
        bytes = bytes.saturating_add(meta.blocks().saturating_mul(512));
        if meta.is_dir() {
            for entry in fs::read_dir(&path)? {
                let entry = entry?;
                match entry.path().symlink_metadata() {
                    Ok(meta) => pending.push((entry.path(), meta)),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
        }
    }
    Ok(bytes)
}

#[cfg(windows)]
pub fn allocated(root: &Path) -> io::Result<u64> {
    root.symlink_metadata()?;
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "allocated blocks are not measured on Windows",
    ))
}

/// Serialize a replacement and its byte delta without blocking readers of the store.
pub fn lock(dir: &Path) -> io::Result<flock::FileLock> {
    flock::FileLock::exclusive(flock::open_lock_file_nonblocking(&beside(
        dir,
        "size.lock",
    ))?)
}

/// The bytes of the store `dir`: the count with the changes added since, or a walk of the store
/// when the count is unknown or has reached `most`, which then sets the count.
pub fn measured(dir: &Path, most: u64, walk: &dyn Fn() -> u64) -> io::Result<(u64, bool)> {
    let _folding = lock(dir)?;
    match fold(dir)? {
        Some(bytes) if bytes < most => Ok((bytes, false)),
        _ => {
            let bytes = walk();
            set(dir, bytes)?;
            Ok((bytes, true))
        }
    }
}

/// Adds the changes recorded since the last fold to the count, `None` when the count or one of
/// them cannot be trusted. Changes recorded meanwhile land in a new file and wait for the next one.
/// The caller must hold the store or fold lock through any repair.
pub fn fold(dir: &Path) -> io::Result<Option<u64>> {
    // A previous process may have died between taking the deltas and
    // publishing their sum. Recount instead of dropping or repeating them.
    let taken = beside(dir, "size.folding");
    if taken.try_exists()? {
        forget(dir);
        return Ok(None);
    }
    match fs::rename(beside(dir, "size.add"), &taken) {
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(read(dir)),
        other => other?,
    }
    let added = regular::read(&taken, 16 << 20).ok().flatten();
    let total = added.and_then(|bytes| {
        let (records, rest) = bytes.as_chunks::<RECORD>();
        let count = read(dir).filter(|_| rest.is_empty())?;
        let sum = records
            .iter()
            .try_fold(i64::try_from(count).ok()?, |sum, record| {
                sum.checked_add(decode(record)?)
            })?;
        u64::try_from(sum).ok()
    });
    match total {
        Some(bytes) => set(dir, bytes)?,
        None => {
            let _ = fs::remove_file(beside(dir, "size"));
        }
    }
    fs::remove_file(taken)?;
    Ok(total)
}

fn beside(dir: &Path, name: &str) -> PathBuf {
    let mut path = dir.as_os_str().to_owned();
    path.push(".");
    path.push(name);
    PathBuf::from(path)
}

fn encode(bytes: i64) -> [u8; RECORD] {
    let mut record = [0; RECORD];
    record[..8].copy_from_slice(&bytes.to_le_bytes());
    record[8..].copy_from_slice(&(!bytes).to_le_bytes());
    record
}

fn decode(record: &[u8; RECORD]) -> Option<i64> {
    let (bytes, check) = record.split_at(8);
    let bytes = i64::from_le_bytes(bytes.try_into().ok()?);
    let check = i64::from_le_bytes(check.try_into().ok()?);
    (check == !bytes).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_tree_counts_hard_links_once_and_never_walks_symlinks() {
        use std::os::unix::fs::MetadataExt;
        let temp = tempfile::tempdir().expect("fixture");
        let root = temp.path().join("target");
        fs::create_dir(&root).expect("target directory");
        let artifact = root.join("artifact");
        fs::write(&artifact, [1; 8192]).expect("allocate artifact");
        fs::hard_link(&artifact, root.join("same-artifact")).expect("hard link");
        let elsewhere = temp.path().join("elsewhere");
        fs::create_dir(&elsewhere).expect("another directory");
        fs::write(elsewhere.join("other"), [1; 16384]).expect("allocate unrelated output");
        let link = root.join("outside");
        std::os::unix::fs::symlink(elsewhere, &link).expect("external link");
        let blocks = |path: &Path| path.symlink_metadata().expect("allocation").blocks();
        assert_eq!(
            allocated(&root).expect("inventory"),
            (blocks(&root) + blocks(&artifact) + blocks(&link)) * 512
        );
    }

    #[test]
    fn a_small_count_folds_deltas_without_walking_or_rewriting_a_quiet_counter() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = &tmp.path().join("store");
        let measure = |walk: &dyn Fn() -> u64| measured(dir, 100, walk).unwrap();
        assert_eq!(measure(&|| 55), (55, true));
        add(dir, 12);
        add(dir, -7);
        assert_eq!(measure(&|| panic!("walk")), (60, false));
        let path = beside(dir, "size");
        let before = super::super::inspect::Identity::of_plain_file(&path).unwrap();
        assert_eq!(measure(&|| panic!("walk")), (60, false));
        assert_eq!(
            super::super::inspect::Identity::of_plain_file(&path),
            Some(before)
        );
        add(dir, 40);
        assert_eq!(measure(&|| 95), (95, true));
    }

    #[test]
    fn concurrent_writers_contribute_each_delta_once() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = &tmp.path().join("store");
        set(dir, 100).unwrap();
        std::thread::scope(|scope| {
            for delta in [10, -5, 20, -15] {
                scope.spawn(move || {
                    for _ in 0..25 {
                        add(dir, delta);
                    }
                });
            }
        });
        assert_eq!(fold(dir).unwrap(), Some(350));
        assert_eq!(fold(dir).unwrap(), Some(350));
    }

    #[test]
    fn bad_counts_and_incomplete_or_impossible_deltas_force_a_recount() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = &tmp.path().join("store");
        let repair = || assert_eq!(measured(dir, 100, &|| 42).unwrap(), (42, true));
        fs::write(beside(dir, "size"), [0; RECORD]).unwrap();
        repair();
        fs::write(beside(dir, "size.add"), [1; RECORD - 1]).unwrap();
        repair();
        fs::write(beside(dir, "size.folding"), encode(12)).unwrap();
        repair();
        add(dir, -43);
        repair();
        add(dir, i64::MAX);
        repair();
        forget(dir);
        assert_eq!(read(dir), None);
    }
}

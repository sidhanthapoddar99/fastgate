//! How many bytes a store holds, counted as its files come and go, so a run checks the store's cap
//! without walking every file in it.
//!
//! Beside the store `<dir>`, outside the files the count covers: `<dir>.size` holds the count as the
//! last fold left it, and each change to the store appends its bytes, more or fewer, to
//! `<dir>.size.add`, which the next fold adds in under `<dir>.size.lock`. Every record carries a
//! check of its own bytes, so a torn or zeroed one makes the count unknown, and an unknown count is
//! found again by a walk. A change whose record is lost drops the count for the same reason.

use fastgate_base::fs::{atomic, flock};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// The count, then its bitwise complement, both little-endian.
const RECORD: usize = 16;

/// Adds `bytes` to the count of the store `dir`. One that cannot be recorded drops the count.
pub(crate) fn add(dir: &Path, bytes: i64) {
    if bytes == 0 {
        return;
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(beside(dir, "size.add"));
    if file
        .and_then(|mut file| file.write_all(&encode(bytes)))
        .is_err()
    {
        forget(dir);
    }
}

/// The count of the store `dir` as the last fold left it, `None` when there is none to trust.
pub(crate) fn read(dir: &Path) -> Option<u64> {
    let bytes = fs::read(beside(dir, "size")).ok()?;
    let record: &[u8; RECORD] = bytes.as_slice().try_into().ok()?;
    u64::try_from(decode(record)?).ok()
}

/// Sets the count of the store `dir`, found by a walk.
pub(crate) fn set(dir: &Path, bytes: u64) -> io::Result<()> {
    let bytes = i64::try_from(bytes).map_err(io::Error::other)?;
    let written = atomic::write_unflushed(&beside(dir, "size"), &encode(bytes));
    written.map_err(|why| io::Error::other(why.cause))
}

/// Drops the count, so the next fold finds it again by a walk.
pub(crate) fn forget(dir: &Path) {
    for name in ["size", "size.add"] {
        let _ = fs::remove_file(beside(dir, name));
    }
}

/// The bytes of the store `dir`: the count with the changes added since, or a walk of the store
/// when the count is unknown or has reached `most`, which then sets the count.
pub(crate) fn measured(dir: &Path, most: u64, walk: &dyn Fn() -> u64) -> io::Result<(u64, bool)> {
    let _folding = flock::FileLock::exclusive(flock::open_lock_file(&beside(dir, "size.lock"))?)?;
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
fn fold(dir: &Path) -> io::Result<Option<u64>> {
    let taken = beside(dir, &format!("size.add.{}", std::process::id()));
    let added = match fs::rename(beside(dir, "size.add"), &taken) {
        Err(why) if why.kind() == io::ErrorKind::NotFound => Vec::new(),
        moved => {
            moved?;
            let read = fs::read(&taken);
            fs::remove_file(&taken)?;
            read?
        }
    };
    let (records, rest) = added.as_chunks::<RECORD>();
    let changes: Option<Vec<i64>> = records.iter().map(decode).collect();
    let total = read(dir).and_then(|count| {
        let changes = changes.filter(|_| rest.is_empty())?;
        let total = changes
            .iter()
            .try_fold(i64::try_from(count).ok()?, |sum, change| {
                sum.checked_add(*change)
            });
        u64::try_from(total?).ok()
    });
    match total {
        Some(total) => set(dir, total).map(|()| Some(total)),
        None => Ok(None),
    }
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

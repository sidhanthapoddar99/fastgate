//! What a fake unit's imitated OS keeps on disk, so any process reads it as it would read a real
//! unit's: each unit's folder holds the limits its OS reports, a ledger of the processes seen in
//! it, and a mark when its maker heard no reply to the create.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::PathBuf;

/// The file whose presence says a unit's maker heard no reply, so the unit may exist.
const LOST: &str = "lost";
/// The ledger: one `<pid> <start ticks>` line per process seen in the unit.
const LEDGER: &str = "members";
/// The unit's tag: its own number and those of the units it nests in.
const CHAIN: &str = "chain";

/// The folder every fake unit of this user keeps its state in, under the temporary folder this
/// process and its children share. It is made private to this user, and refused when it is not.
pub fn root() -> io::Result<PathBuf> {
    let me = rustix::process::geteuid().as_raw();
    let root = std::env::temp_dir().join(format!("fastgate-fake-isolation-{me}"));
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&root)?;
    let meta = std::fs::symlink_metadata(&root)?;
    if !meta.is_dir() || meta.uid() != me || meta.mode() & 0o077 != 0 {
        return Err(io::Error::other(format!(
            "{} is not a private folder of this user",
            root.display()
        )));
    }
    Ok(root)
}

/// The folder of unit `id`.
pub fn dir(id: u64) -> io::Result<PathBuf> {
    Ok(root()?.join(id.to_string()))
}

/// Makes unit `id`'s folder empty, dropping what a unit of a reused number left.
pub(super) fn make(id: u64) -> io::Result<PathBuf> {
    let dir = dir(id)?;
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
    Ok(dir)
}

/// Removes unit `id`'s folder once the unit is gone, or once a test is done with a unit whose
/// maker heard no reply.
pub fn remove(id: u64) {
    if let Ok(dir) = dir(id) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Marks unit `id` as made with no reply to its maker.
pub(super) fn mark_lost(id: u64) -> io::Result<()> {
    write(id, LOST, "")
}

/// Whether unit `id`'s maker heard no reply to its create.
pub fn lost(id: u64) -> io::Result<bool> {
    match std::fs::symlink_metadata(dir(id)?.join(LOST)) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Writes what unit `id`'s OS reports in `file`.
pub(super) fn write(id: u64, file: &str, value: &str) -> io::Result<()> {
    std::fs::write(dir(id)?.join(file), value)
}

/// What unit `id`'s OS reports in `file`, or `None` when it reports nothing there.
pub fn reported(id: u64, file: &str) -> io::Result<Option<String>> {
    match std::fs::read_to_string(dir(id)?.join(file)) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Every process unit `id`'s ledger names, by its ID and start ticks. A unit with no folder has
/// seen nothing.
pub fn ledger(id: u64) -> io::Result<BTreeSet<(u32, u64)>> {
    let text = match std::fs::read_to_string(dir(id)?.join(LEDGER)) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(e) => return Err(e),
    };
    Ok(text
        .lines()
        .filter_map(|line| {
            let (pid, start) = line.split_once(' ')?;
            Some((pid.parse().ok()?, start.parse().ok()?))
        })
        .collect())
}

/// Writes unit `id`'s tag, which names it and every unit it nests in.
pub(super) fn write_chain(id: u64, tag: &str) -> io::Result<()> {
    write(id, CHAIN, tag)
}

/// Adds `seen` to the ledger of unit `id` and of every unit it nests in, because a process in a
/// unit is in each unit around it.
pub(super) fn record_up(id: u64, seen: &[(u32, u64)]) -> io::Result<()> {
    if seen.is_empty() {
        return Ok(());
    }
    let mut units = reported(id, CHAIN)?
        .map(|tag| super::scan::chain(&tag))
        .unwrap_or_default();
    if !units.contains(&id) {
        units.push(id);
    }
    record(&units, seen)
}

/// Adds `seen` to the ledger of every unit in `units` that still has a folder.
pub(super) fn record(units: &[u64], seen: &[(u32, u64)]) -> io::Result<()> {
    if seen.is_empty() {
        return Ok(());
    }
    let lines: String = seen
        .iter()
        .map(|(pid, start)| format!("{pid} {start}\n"))
        .collect();
    for &id in units {
        let dir = dir(id)?;
        if !dir.is_dir() {
            continue;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(dir.join(LEDGER))?;
        file.write_all(lines.as_bytes())?;
    }
    Ok(())
}

/// The ledger file of unit `id`, for a process that reads it without this crate.
pub(super) fn ledger_path(id: u64) -> io::Result<PathBuf> {
    Ok(dir(id)?.join(LEDGER))
}

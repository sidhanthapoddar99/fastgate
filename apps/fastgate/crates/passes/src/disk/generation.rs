//! The live generation: the pointer file names it, and it is only ever raised, by rename. A new
//! generation's folders are made and flushed whole before the pointer names it, so a reader never
//! meets a generation without its marks.
//!
//! Raising the pointer is the one step that takes a lock, `reset.lock`, because two resets that both
//! read one value could otherwise lower the pointer when the slower one renames last. A look-up and
//! a publish only read the pointer.

use super::layout::{
    CACHEDIR_BODY, CACHEDIR_TAG, FOLDERS, POINTER, RESET_LOCK, TAGGED, canonical_number,
    generation_folder, parse_generation_folder,
};
use super::{Folder, file};
use crate::error::{At, damaged};
use rustix::fs::{self, FlockOperation, Mode, OFlags, ResolveFlags};
use std::fs::File;
use std::io::Read;

/// The longest pointer file read: twenty digits and a newline, with room to spare.
const MAX_POINTER: u64 = 32;

/// The generation the pointer names, or none when the store has no pointer yet.
pub(crate) fn read_pointer(tree: &Folder) -> fastgate_diag::Result<Option<u64>> {
    let path = tree.join(POINTER);
    let Some(file) = tree.open_file(POINTER).at(&path, "opened")? else {
        return Ok(None);
    };
    let mut text = Vec::new();
    file.take(MAX_POINTER)
        .read_to_end(&mut text)
        .at(&path, "read")?;
    let number = std::str::from_utf8(&text)
        .ok()
        .and_then(|text| text.strip_suffix('\n'))
        .and_then(canonical_number);
    number
        .map(Some)
        .ok_or_else(|| damaged(&path, "the pointer does not hold one generation number"))
}

/// The live generation, made first when the store is new. Only a new store takes the lock.
pub(crate) fn live_or_first(tree: &Folder) -> fastgate_diag::Result<u64> {
    if let Some(number) = read_pointer(tree)? {
        return Ok(number);
    }
    locked(tree, || match read_pointer(tree)? {
        Some(number) => Ok(number),
        None => advance(tree, 0),
    })
}

/// Starts a new generation above the live one and every generation folder, and points at it.
pub(crate) fn reset(tree: &Folder) -> fastgate_diag::Result<u64> {
    locked(tree, || {
        let live = read_pointer(tree)?.unwrap_or(0);
        advance(tree, live)
    })
}

/// Every generation folder's number, in no order.
pub(crate) fn folders(tree: &Folder) -> fastgate_diag::Result<Vec<u64>> {
    let names = tree.names().at(tree.path(), "listed")?;
    Ok(names
        .iter()
        .filter_map(|name| parse_generation_folder(name))
        .collect())
}

fn advance(tree: &Folder, live: u64) -> fastgate_diag::Result<u64> {
    let highest = folders(tree)?.into_iter().max().unwrap_or(0).max(live);
    let next = highest
        .checked_add(1)
        .ok_or_else(|| damaged(tree.path(), "no generation number is left"))?;
    make_generation(tree, next)?;
    let path = tree.join(POINTER);
    file::replace(tree, POINTER, format!("{next}\n").as_bytes()).at(&path, "replaced")?;
    Ok(next)
}

/// Makes `gen-<number>` with every folder, tags the disposable ones, and flushes it all.
fn make_generation(tree: &Folder, number: u64) -> fastgate_diag::Result<()> {
    let name = generation_folder(number);
    let path = tree.join(&name);
    if !tree.make(&name).at(&path, "made")? {
        return Err(damaged(
            &path,
            "it exists, though it is above every generation",
        ));
    }
    let generation = tree.child(&name).at(&path, "opened")?;
    for folder in FOLDERS {
        generation
            .make(folder)
            .at(&generation.join(folder), "made")?;
    }
    for folder in TAGGED {
        let tagged = generation
            .child(folder)
            .at(&generation.join(folder), "opened")?;
        file::create_mark(&tagged, CACHEDIR_TAG, CACHEDIR_BODY)
            .at(&tagged.join(CACHEDIR_TAG), "written")?;
    }
    generation.sync().at(&path, "flushed")?;
    tree.sync().at(tree.path(), "flushed")
}

/// Runs `work` holding the reset lock, waiting for another reset to finish first.
fn locked<T>(
    tree: &Folder,
    work: impl FnOnce() -> fastgate_diag::Result<T>,
) -> fastgate_diag::Result<T> {
    let path = tree.join(RESET_LOCK);
    let flags = OFlags::RDWR | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let inside = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV;
    let fd = fs::openat2(
        tree.fd(),
        RESET_LOCK,
        flags,
        Mode::RUSR | Mode::WUSR,
        inside,
    )
    .map_err(std::io::Error::from)
    .at(&path, "opened")?;
    let lock = File::from(fd);
    fs::flock(&lock, FlockOperation::LockExclusive)
        .map_err(std::io::Error::from)
        .at(&path, "locked")?;
    // Closing the file releases the lock, also when `work` fails.
    work()
}

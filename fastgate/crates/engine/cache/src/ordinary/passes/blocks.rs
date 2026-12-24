//! The block of an attempt: an empty file, made before the first process of a target starts and held
//! for as long as the process lives that hears how the target ends. While it is held it says nothing,
//! so a run under way costs no other run its reuse. Once nobody holds it, it ends the older passes
//! over the same files as the mark of a red end does. So a run that is killed after it saw a failure
//! leaves no older pass behind, and neither does one that cannot write the failure down.
//!
//! - An attempt that ends green takes its own block away with [`Block::lift`], and never one of
//!   another attempt. One that is stopped does so with [`Block::stopped`] unless it saw a failure.
//! - Before a failure is told to anyone, its mark is written, or the attempt lets go of its block
//!   with [`Block::let_go`].
//! - A block that an attempt left behind becomes a mark for the same files when the next run opens
//!   the store to write.
//!
//! The file needs no room of its own, so it can often be made on a full disk. Where it cannot be
//! made, nothing answers from the store at all, because a failure could not end a pass there.

use super::super::Results;
use super::marks::{self, MARKS, red};
use super::{Passes, VerdictKey};
use crate::maintenance::{LockMode, step, with_ordinary};
use fastgate_base::fs::alive::{self, Owner, Sign};
use fastgate_store::entry_dir;
use std::path::{Path, PathBuf};
use std::{fs, io};

/// The folder of the blocks, beside the passes. It holds one file for each target that runs now.
const BLOCKS: &str = "blocks";
/// What the name of a file begins with that only asks whether one can be made.
const TRIAL: &str = "trial";

/// The block of one attempt. Dropping it lets go of it, so it counts from then on.
#[derive(Debug)]
#[must_use = "a block that is dropped ends the older passes"]
pub struct Block {
    sign: Option<Sign>,
    path: PathBuf,
}

impl Block {
    /// Makes the block count for everyone from now on, also while this process lives. For an attempt
    /// that saw a failure and did not write it down yet.
    pub fn let_go(&mut self) {
        self.sign = None;
    }

    /// Ends an attempt that did not end green and whose end tells of no failure, such as one that the
    /// user stopped. One that let go of its block saw a failure before that, so the block stays.
    pub fn stopped(self) {
        if self.sign.is_some() {
            self.lift();
        }
    }

    /// Takes the block away. The attempt says nothing against an older pass, or its mark does.
    pub fn lift(self) {
        // One that cannot be removed counts, which costs a run.
        let _ = step("lift", || fs::remove_file(&self.path));
    }
}

impl Passes<'_> {
    /// Puts a block for one attempt over the files of `failed`. The caller holds it, and starts no
    /// process of the target before.
    ///
    /// `None` when the store takes no new file. The older passes of the target are taken back then,
    /// because nothing else would end them if this run is killed. When that does not work either, a
    /// failure says so at its end.
    pub fn block(&self, failed: &VerdictKey) -> Option<Block> {
        let block = self.store.place(failed, &red(self.run)).ok();
        if block.is_none() {
            self.store.withdraw(&failed.target);
        }
        block
    }
}

impl Results {
    /// Makes the folders of the blocks and of the marks while there is room for them.
    pub(in crate::ordinary) fn make_folders(folder: &Path) {
        for name in [BLOCKS, MARKS] {
            // Without them no block can be placed, so nothing is reused.
            let _ = entry_dir(&folder.join(name));
        }
    }

    /// Makes the file and locks it in one step with the lock of the store, so nobody finds a block
    /// that its owner does not hold yet.
    fn place(&self, failed: &VerdictKey, id: &str) -> io::Result<Block> {
        #[cfg(test)]
        crate::maintenance::full::refuse()?;
        let mark = self.failure(failed);
        let name = format!("{}.{id}", marks::hash_of(&mark));
        let sign = step("block", || {
            with_ordinary(&mark, LockMode::Exclusive, |mark| {
                Sign::of_life(&mark.with_file_name(BLOCKS).join(&name))
            })
        })??;
        Ok(Block {
            sign: Some(sign),
            path: self.folder.join(BLOCKS).join(name),
        })
    }

    /// Whether a block can be placed now, asked once for each time that the store is opened. A look
    /// that writes nothing does not ask.
    pub(super) fn takes_blocks(&self) -> bool {
        !self.writable
            || *self.takes_blocks.get_or_init(|| {
                let path = self.folder.join(BLOCKS).join(marks::unique(TRIAL));
                let sign = Sign::of_life(&path);
                // Whoever settles the blocks removes one that a killed run left, and says nothing of
                // it. So this file needs no lock of the store.
                let _ = fs::remove_file(&path);
                sign.is_ok()
            })
    }

    /// Whether the store took no block, so that no pass answered.
    pub fn takes_nothing(&self) -> bool {
        self.takes_blocks.get() == Some(&false)
    }

    /// The marks that the blocks leave which nobody holds any more, over the files whose mark lies at
    /// `mark`. An empty one says that nobody can tell.
    pub(super) fn left_blocks(&self, mark: &Path) -> Vec<String> {
        let hash = marks::hash_of(mark);
        let left = blocks(&self.folder.join(BLOCKS), |of| of == hash);
        left.map_or_else(
            |_| vec![String::new()],
            |left| left.into_iter().map(|(name, _)| id_of(&name)).collect(),
        )
    }

    /// Turns each block that its owner left into the mark of a failure over the same files. Asked
    /// once for each time that the store is opened, so the folder holds what runs now and little else.
    pub(super) fn settle_blocks(&self) {
        if !self.writable {
            return;
        }
        self.settled.get_or_init(|| {
            let folder = self.folder.join(BLOCKS);
            if blocks(&folder, |_| true).is_ok_and(|left| !left.is_empty()) {
                let _ = with_ordinary(&folder, LockMode::Exclusive, settle_all);
            }
        });
    }
}

/// Turns the blocks in `folder` that their owners left into marks. The caller has the store alone, so
/// each block that is only just made is held already.
fn settle_all(folder: &Path) {
    let left = blocks(folder, |_| true).unwrap_or_default();
    // The owner of a block that cannot be asked may live.
    let gone = left.iter().filter(|(_, owner)| *owner == Some(Owner::Gone));
    for (name, _) in gone {
        let marked = match name.split_once('.') {
            // The block was not flushed either, so its mark does not wait for the disk. The mark takes
            // the place of one that may be newer than the block. So it is a new one: with the block's
            // own name in the key, a pass from between the two would answer again.
            Some((hash, id)) => {
                let mark = folder.with_file_name(marks::file_name(hash));
                marks::write(&mark, &red(id)).is_ok()
            }
            None => true,
        };
        if marked {
            let _ = step("lift", || fs::remove_file(folder.join(name)));
        }
    }
}

fn id_of(name: &str) -> String {
    let id = name.split_once('.').map(|(_, id)| id);
    id.unwrap_or_default().to_owned()
}

/// The names in `folder` whose owner is gone, or cannot be asked, and whose part before the point is
/// one that `counts`. A file that only asked for room has no such part.
fn blocks(
    folder: &Path,
    counts: impl Fn(&str) -> bool,
) -> io::Result<Vec<(String, Option<Owner>)>> {
    let entries = match fs::read_dir(folder) {
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut left = Vec::new();
    for entry in entries {
        let Ok(name) = entry?.file_name().into_string() else {
            continue;
        };
        if !counts(name.split_once('.').map_or("", |(of, _)| of)) {
            continue;
        }
        match alive::owner(&folder.join(&name)) {
            Ok(Owner::Lives | Owner::None) => {}
            Ok(owner) => left.push((name, Some(owner))),
            Err(_) => left.push((name, None)),
        }
    }
    left.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(left)
}

/// When the attempt began that has run for longest of those that still run, or that nobody can tell
/// of. No mark from after that goes.
pub(super) fn oldest(folder: &Path) -> io::Result<Option<std::time::SystemTime>> {
    let mut oldest = None;
    for entry in fs::read_dir(folder.join(BLOCKS))? {
        let made = match entry?.metadata().and_then(|entry| entry.modified()) {
            Err(why) if why.kind() == io::ErrorKind::NotFound => continue,
            made => made?,
        };
        oldest = Some(oldest.map_or(made, |oldest| made.min(oldest)));
    }
    Ok(oldest)
}

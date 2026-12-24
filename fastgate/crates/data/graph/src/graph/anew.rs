//! Making a new graph, for a project that has none and in place of one that is spoiled or has grown
//! too large.

use crate::format::disk::{flush_folder, rename, trouble};
use crate::graph::files::{Lock, Member, log_path, members};
use crate::log::{Head, Log, Mark};
use crate::{Answer, Graph, Trouble};
use std::path::Path;

/// Writes the first log of a new life, and returns its number. The write lock is held.
pub(crate) fn make(folder: &Path) -> Answer<u32> {
    let numbers = members(folder)?
        .into_iter()
        .map(|(member, _)| match member {
            Member::Log(number) => number,
            Member::Pack(_) => 0,
        });
    let number = numbers.max().unwrap_or(0) + 1;
    let drawn = fastgate_base::random::uuid().map_err(trouble(folder, "given a number"))?;
    let drawn: String = drawn.chars().filter(|c| *c != '-').skip(16).collect();
    let life = u64::from_str_radix(&drawn, 16);
    let life = life.map_err(|why| trouble(folder, "given a number")(std::io::Error::other(why)))?;
    let head = Head {
        life,
        number,
        base: 0,
        middle: 0,
        next: [0; 4],
        seq: 0,
    };
    let log = Log::create(&log_path(folder, number), head)?;
    log.sync()?;
    flush_folder(folder)?;
    log.set(Mark::Used)?;
    Ok(number)
}

/// Where the last spoiled graph is kept, to look at.
const ASIDE: &str = "1-spoiled";

impl Graph {
    /// Makes a new and empty graph in place of the spoiled one in `folder`, whose files are put
    /// aside. When another process has done so already, that one's graph is opened.
    ///
    /// `spoiled` is the graph that gave the error, or `None` when it could not even be opened.
    pub fn start_over(folder: &Path, spoiled: Option<Self>) -> Answer<Self> {
        let life = spoiled.map(|graph| graph.log.head.life);
        Self::anew(folder, life)
    }

    /// Makes a new and empty graph in place of this one, whose files are removed. Everybody who has
    /// it open gets [`Trouble::Renewed`].
    pub fn begin_anew(self) -> Answer<Self> {
        let new = Self::anew(&self.folder, Some(self.log.head.life))?;
        // It is no spoiled one, so nobody wants to look at it, and it is large.
        let aside = self.folder.join(ASIDE);
        match std::fs::remove_dir_all(&aside) {
            Err(why) if why.kind() != std::io::ErrorKind::NotFound => {
                Err(trouble(&aside, "removed")(why))
            }
            _ => Ok(new),
        }
    }

    /// A new graph in place of the one that bears the number `life`, or of one that nobody could
    /// open.
    fn anew(folder: &Path, life: Option<u64>) -> Answer<Self> {
        {
            // A fold must not go on from what is put aside here.
            let _no_fold = Lock::Fold.wait(folder)?;
            let _nobody_writes = Lock::Write.wait(folder)?;
            match Self::newest(folder, Vec::new()) {
                Ok(Some(graph)) if life.is_none_or(|life| life != graph.log.head.life) => {
                    return Ok(graph);
                }
                Ok(_) | Err(Trouble::Spoiled { .. }) => {}
                Err(trouble) => return Err(trouble),
            }
            // First the new one: whoever comes in between finds it, or the old one as a whole.
            let number = make(folder)?;
            put_aside(folder, number)?;
        }
        Self::open(folder)
    }
}

fn put_aside(folder: &Path, new: u32) -> Answer<()> {
    let aside = folder.join(ASIDE);
    if aside.exists() {
        std::fs::remove_dir_all(&aside).map_err(trouble(&aside, "removed"))?;
    }
    let mut make = fastgate_base::fs::atomic::private_dir_builder();
    let made = make.recursive(true).create(&aside);
    made.map_err(trouble(&aside, "created"))?;
    for (member, path) in members(folder)? {
        if member != Member::Log(new) {
            rename(&path, &aside.join(path.file_name().unwrap_or_default()))?;
        }
    }
    Ok(())
}

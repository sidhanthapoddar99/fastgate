//! Making a new graph, for a project that has none and in place of one that is spoiled or has grown
//! too large.

use crate::format::disk::{flush_folder, rename, trouble};
use crate::graph::Quiet;
use crate::graph::files::{Lock, Member, log_path, members};
use crate::log::{Head, Log, Mark};
use crate::{Answer, Graph, Trouble};
use std::path::Path;
use std::time::Duration;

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
        let quiet = Quiet {
            _no_fold: Lock::Fold.wait(folder)?,
            _nobody_writes: Lock::Write.wait(folder)?,
        };
        Self::anew(folder, life, &quiet)
    }

    /// Makes a new graph in place of this one, whose files are removed. It holds only the newest green
    /// of each target and check that still counts. Everybody who has the old one open gets
    /// [`Trouble::Renewed`]. `None` when somebody writes into it or folds it for longer than
    /// `patience`. Then it stays as it is.
    pub fn begin_anew(mut self, patience: Duration) -> Answer<Option<Self>> {
        // What the look below needs is read from the disk here, while nobody has to wait for it.
        let _ = self.carried();
        let Some(quiet) = Quiet::within(&self.folder, patience)? else {
            return Ok(None);
        };
        // What others wrote until now counts too, a failure above all. Where the graph is another one
        // by now, or cannot be read, there is nothing to take over, and everything runs once more.
        let carried = self.refresh().and_then(|()| self.carried());
        let mut new = Self::anew(&self.folder, Some(self.log.head.life), &quiet)?;
        if let Ok(carried) = carried {
            // What it lacks after trouble runs once more.
            let _ = new.take_over(carried);
        }
        drop(quiet);
        // It is no spoiled one, so nobody wants to look at it, and it is large.
        let aside = self.folder.join(ASIDE);
        match std::fs::remove_dir_all(&aside) {
            Err(why) if why.kind() != std::io::ErrorKind::NotFound => {
                Err(trouble(&aside, "removed")(why))
            }
            _ => Ok(Some(new)),
        }
    }

    /// A new graph in place of the one that bears the number `life`, or of one that nobody could
    /// open. It is quiet until the new one is in its place: a fold must not go on from what is put
    /// aside here.
    fn anew(folder: &Path, life: Option<u64>, _quiet: &Quiet) -> Answer<Self> {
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

//! The process table as `/proc` shows it, which every listing of a process group's tree reads.

use fastgate_base::proc::{Stat, vanished};
use std::io;
use std::path::Path;

/// One process as `/proc/<pid>/stat` gives it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Task {
    pub(super) parent: u32,
    pub(super) group: i32,
    pub(super) started: u64,
    /// Its first thread has ended.
    pub(super) zombie: bool,
    /// The kernel is taking it off the table.
    pub(super) dead: bool,
    threads: u32,
    /// The kernel has begun to end its first thread.
    exiting: bool,
}

/// The kernel's `PF_EXITING` task flag, which `do_exit` sets before anything else.
const PF_EXITING: u32 = 0x4;

impl Task {
    /// Whether it still runs something. A process whose first thread has ended shows as a zombie
    /// while its other threads work on.
    pub(super) fn runs(&self) -> bool {
        !self.zombie || !self.alone()
    }

    /// Whether its first thread has begun to end, or has ended. `do_exit` drops the memory map
    /// well before the task shows as a zombie, and from then on its `/proc` files are root-owned,
    /// so for that window stat still shows it running while its counters are closed.
    pub(super) fn ending(&self) -> bool {
        self.zombie || self.exiting
    }

    /// Whether no thread but its first is left. A thread that has begun to end never runs the
    /// program again, so an ending task that is alone has finished its work.
    pub(super) fn alone(&self) -> bool {
        self.threads <= 1
    }

    /// Nothing reads the session, but a line whose session is not a number is still refused.
    pub(super) fn parse(stat: &[u8]) -> Option<Self> {
        let stat = Stat::parse_bytes(stat)?;
        let state = stat.state()?;
        stat.session::<i32>()?;
        Some(Self {
            parent: stat.parent()?,
            group: stat.group()?,
            started: stat.start_time()?,
            zombie: matches!(state, "Z" | "X"),
            dead: state == "X",
            threads: stat.threads()?,
            exiting: stat.flags()? & PF_EXITING != 0,
        })
    }

    /// The process whose stat file is `path`, read with `read`, or `None` once it has ended.
    pub(super) fn read(
        path: &Path,
        read: impl FnOnce(&Path) -> io::Result<Vec<u8>>,
    ) -> Result<Option<Self>, String> {
        match read(path) {
            Ok(stat) => Self::parse(&stat)
                .map(Some)
                .ok_or_else(|| format!("{} has malformed process fields", path.display())),
            Err(e) if vanished(&e) => Ok(None),
            Err(e) => Err(format!("{} could not be read: {e}", path.display())),
        }
    }
}

/// Every process in `/proc` by its ID, each stat read with `read`. A process that ended between
/// the listing and the read is left out, because it is gone. Any other failure is an entry of its
/// own, so the caller chooses between stopping there and using the rest.
pub(super) fn entries(
    read: impl Fn(&Path) -> io::Result<Vec<u8>>,
) -> Result<impl Iterator<Item = Result<(u32, Task), String>>, String> {
    let unlisted = |e: io::Error| format!("/proc could not be listed: {e}");
    let listing = std::fs::read_dir("/proc").map_err(unlisted)?;
    Ok(listing.filter_map(move |entry| {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => return Some(Err(unlisted(e))),
        };
        let pid = entry.file_name().to_str()?.parse().ok()?;
        let task = Task::read(&entry.path().join("stat"), &read).transpose()?;
        Some(task.map(|task| (pid, task)))
    }))
}

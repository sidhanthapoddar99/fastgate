//! One process's view of the graph: the newest log, what it says, and the packed files below it.

mod add;
mod advice;
mod anew;
mod carried;
mod files;
mod fold;
mod look;
mod size;
mod writing;

use crate::calls::still;
use crate::format::disk::{exists, trouble};
use crate::log::news::News;
use crate::log::{Head, Log, Mark};
use crate::model::*;
use crate::pack::Pack;
use crate::{Answer, Folded, RunGraph, Trouble};
use fastgate_base::fs::flock::FileLock;
use files::{Lock, Member, log_path, members, pack_path};
use look::withdrawn_in;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The run graph in one folder.
pub struct Graph {
    pub(crate) folder: PathBuf,
    pub(crate) log: Log,
    pub(crate) news: News,
    /// The packed files, the newer one first.
    pub(crate) packs: Vec<Pack>,
    /// When the proofs of a name were withdrawn, from the packed files. It is read when they are
    /// opened, so that no lookup can come before it.
    pub(crate) withdrawn: BTreeMap<Name, Seq>,
}

/// The log that is the graph with what it says, or `None` when there is no graph yet.
///
/// That is the newest one in use, but for one case. When the power goes while a fold changes the
/// logs, the new one may lack its last frames. Then nobody was told anything that only stands in
/// it, since no sync of it had ended, and the log before it is still there and has it all.
fn log_in_use(folder: &Path) -> Answer<Option<(Log, News)>> {
    let mut logs = members(folder)?;
    logs.retain(|(member, _)| matches!(member, Member::Log(_)));
    while let Some((_, path)) = logs.pop() {
        let Some(log) = Log::open(&path)? else {
            // A fold has removed it, so a newer one is in use by now.
            return log_in_use(folder);
        };
        let Some(mut log) = log else { continue };
        let mut news = News::new(&log.head);
        match log.read_on(|frame| news.take(frame)) {
            Ok(()) => return Ok(Some((log, news))),
            Err(Trouble::Spoiled { .. }) if !logs.is_empty() && !log.is_synced()? => {}
            Err(trouble) => return Err(trouble),
        }
    }
    Ok(None)
}

impl Graph {
    /// Opens the graph in `folder`, and makes both when there is none.
    ///
    /// After [`Trouble::Spoiled`], here or in any call, use [`Graph::start_over`].
    pub fn open(folder: &Path) -> Answer<Self> {
        if !folder.is_dir() {
            let mut make = fastgate_base::fs::atomic::private_dir_builder();
            let made = make.recursive(true).create(folder);
            made.map_err(trouble(folder, "created"))?;
        }
        if let Some(graph) = Self::newest(folder, Vec::new())? {
            return Ok(graph);
        }
        {
            let _nobody_writes = Lock::Write.wait(folder)?;
            if log_in_use(folder)?.is_none() {
                anew::make(folder)?;
            }
        }
        Self::newest(folder, Vec::new())?.ok_or(Trouble::Renewed)
    }

    /// Opens the log in use and what it stands on, or gives `None` when there is no graph. `have`
    /// are packed files that may still be in use.
    pub(crate) fn newest(folder: &Path, mut have: Vec<Pack>) -> Answer<Option<Self>> {
        let mut before = None;
        while let Some((log, news)) = log_in_use(folder)? {
            let gone = match log.mark(Mark::Left)? {
                Some(_) => log.spoiled("the log after it is gone"),
                None => match open_packs(folder, &log.head, &mut have)? {
                    Ok(packs) => {
                        return Ok(Some(Self {
                            folder: folder.to_owned(),
                            withdrawn: withdrawn_in(&packs)?,
                            log,
                            news,
                            packs,
                        }));
                    }
                    Err(path) => Trouble::Spoiled {
                        path,
                        what: "it is missing",
                    },
                },
            };
            // A fold may have passed since the folder was listed. Then there is a newer log now.
            if before.replace(log.head.number) == Some(log.head.number) {
                return Err(gone);
            }
        }
        Ok(None)
    }

    /// The green `outcome` of `attempt`, for a process that will hear whether it counts.
    pub fn waiting(&self, attempt: Attempt, outcome: Outcome) -> Waiting {
        Waiting {
            life: self.log.head.life,
            attempt,
            outcome,
        }
    }

    pub(crate) fn read_on(&mut self) -> Answer<()> {
        let news = &mut self.news;
        self.log.read_on(|frame| news.take(frame))
    }

    /// Whether a fold has put another log in the place of this one.
    fn is_replaced(&self) -> Answer<bool> {
        let next = log_path(&self.folder, self.log.head.number + 1);
        if exists(&next) && Log::open(&next)?.is_none_or(|log| log.is_some()) {
            return Ok(true);
        }
        // An older log is always removed before a newer one, so this one cannot be old and there.
        Ok(!exists(self.log.path()))
    }

    /// Takes in what others wrote since the last call.
    pub(crate) fn refresh(&mut self) -> Answer<()> {
        if !self.is_replaced()? {
            return self.read_on();
        }
        let life = self.log.head.life;
        let have = std::mem::take(&mut self.packs);
        let newest = Self::newest(&self.folder, have)?;
        *self = newest
            .filter(|graph| graph.log.head.life == life)
            .ok_or(Trouble::Renewed)?;
        Ok(())
    }

    /// Returns when all that this process has written is on the disk.
    pub(crate) fn make_last(&mut self) -> Answer<()> {
        let mine = Some(self.log.end);
        if self.log.mark(Mark::Synced)? >= mine {
            return Ok(());
        }
        let _lock = Lock::Sync.wait(&self.folder)?;
        if self.log.mark(Mark::Synced)? >= mine {
            return Ok(());
        }
        // What others wrote in the meantime goes along, and they need no sync of their own.
        self.read_on()?;
        self.log.sync()?;
        self.log.set(Mark::Synced)
    }

    /// Runs `step` while nobody writes into the graph in `folder` or folds it, such as one that
    /// moves the folder away. Whoever waited for the lock then finds that its graph is gone.
    /// `None` when somebody is at it for longer than `patience`.
    pub fn while_still<T>(
        folder: &Path,
        patience: Duration,
        step: impl FnOnce() -> T,
    ) -> Answer<Option<T>> {
        let quiet = Quiet::within(folder, patience)?;
        Ok(quiet.map(|_quiet| step()))
    }
}

/// As long as it is there, nobody writes into a graph or folds it.
struct Quiet {
    _no_fold: FileLock,
    _nobody_writes: FileLock,
}

impl Quiet {
    /// `None` when somebody is at the graph in `folder` for longer than `patience`.
    fn within(folder: &Path, patience: Duration) -> Answer<Option<Self>> {
        let until = Instant::now() + patience;
        let take = |lock: Lock| loop {
            let taken = lock.take_if_free(folder)?;
            if taken.is_some() || Instant::now() >= until {
                return Ok(taken);
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let Some(no_fold) = take(Lock::Fold)? else {
            return Ok(None);
        };
        let nobody_writes = take(Lock::Write)?;
        Ok(nobody_writes.map(|nobody_writes| Self {
            _no_fold: no_fold,
            _nobody_writes: nobody_writes,
        }))
    }
}

/// The packed files that a log stands on, the newest first, or the path of one that is not there.
fn open_packs(
    folder: &Path,
    head: &Head,
    have: &mut Vec<Pack>,
) -> Answer<Result<Vec<Pack>, PathBuf>> {
    let mut packs = Vec::new();
    let mut next = vec![head.base, head.middle];
    while let Some(number) = next.pop() {
        if number == 0 {
            continue;
        }
        let pack = match have.iter().position(|pack| pack.number() == number) {
            Some(at) => have.swap_remove(at),
            None => {
                let path = pack_path(folder, number);
                match Pack::open(&path, head.life, number)? {
                    Some(pack) => pack,
                    None => return Ok(Err(path)),
                }
            }
        };
        next.push(pack.below());
        packs.push(pack);
    }
    Ok(Ok(packs))
}

impl RunGraph for Graph {
    fn add(&mut self, piece: &Piece) -> Answer<Added> {
        self.write(piece)
    }

    fn find(&mut self, works: &[Print]) -> Answer<Vec<Option<Work>>> {
        self.refresh()?;
        self.look(works)
    }

    fn accept(&mut self, chosen: &[Chosen]) -> Answer<Vec<bool>> {
        let works: Vec<Print> = chosen.iter().map(|c| c.work).collect();
        let _nobody_writes = Lock::Write.wait(&self.folder)?;
        Ok(still(chosen, &self.find(&works)?))
    }

    fn entries(&mut self, set: NameSet) -> Answer<Vec<Entry>> {
        self.entries_of(set)
    }

    fn detail(&mut self, detail: Detail) -> Answer<(u16, Vec<u8>)> {
        self.detail_of(detail)
    }

    fn numbers(&mut self, names: &[Print]) -> Answer<Vec<Option<Name>>> {
        self.refresh()?;
        self.numbers_of(names)
    }

    fn text(&mut self, name: Name) -> Answer<(u8, Vec<u8>)> {
        self.text_of(name)
    }

    fn walk(&mut self, from: &[Name], way: Way) -> Answer<Vec<Name>> {
        self.refresh()?;
        self.reached(from, way)
    }

    fn worktrees(&mut self) -> Answer<Vec<Worktree>> {
        self.refresh()?;
        self.all_worktrees()
    }

    fn worktree(&mut self, path: Print) -> Answer<Option<Worktree>> {
        self.refresh()?;
        self.worktree_at(path.key())
    }

    fn contents(&mut self, at: Snapshot) -> Answer<Vec<(Name, Print)>> {
        self.contents_of(at)
    }

    fn fold(&mut self, stop: &dyn Fn() -> bool) -> Answer<Folded> {
        self.fold_now(stop)
    }
}

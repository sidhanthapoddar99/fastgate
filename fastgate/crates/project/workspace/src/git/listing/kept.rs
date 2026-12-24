//! The listings a process keeps, one for each checkout and index, and the checkouts that a thread
//! lists now. A reader that comes while another thread lists the same checkout waits for that
//! listing, so each moment of a run asks Git once.

use super::LsFiles;
use crate::git::Repo;
use fastgate_base::fs::inspect::Identity;
use fastgate_base::started::Mark;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

/// A listing and the checkout and index it was read from.
struct Kept {
    top: PathBuf,
    index: PathBuf,
    identity: Identity,
    /// When the listing began. `None` for one read in another process, which counts as the oldest.
    began: Option<Instant>,
    /// Taken before the listing began.
    mark: Mark,
    listed: Arc<LsFiles>,
    /// A look at the checkout made or took it, so the next look does not take it.
    looked: bool,
}

struct Store {
    kept: Vec<Kept>,
    /// The checkout's top and index of each listing a thread reads now.
    making: Vec<(PathBuf, PathBuf)>,
}

static STORE: Mutex<Store> = Mutex::new(Store {
    kept: Vec::new(),
    making: Vec::new(),
});

/// Wakes the readers that wait for a listing in the making.
static MADE: Condvar = Condvar::new();

fn store() -> MutexGuard<'static, Store> {
    STORE.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Store {
    /// The listing of `repo`'s checkout while its index is the file the listing was read from.
    fn of(&mut self, repo: &Repo) -> Option<&mut Kept> {
        let (index, now) = (repo.index_file(), repo.index_identity()?);
        let at = |kept: &&mut Kept| kept.top == repo.top && kept.index == index;
        (self.kept.iter_mut()).find(|kept| at(kept) && kept.identity == now)
    }

    fn making(&self, repo: &Repo) -> bool {
        let index = repo.index_file();
        (self.making.iter()).any(|(top, at)| *top == repo.top && *at == index)
    }

    /// Keeps `listed`, read as `reading` says, for the readers after this one, in the place of the
    /// listing of an older index or of one that began earlier. It keeps nothing when the index is
    /// no longer the file the listing began on, so a listing torn by a change of the index is
    /// never kept and never evicts the listing of the newer index. A listing with an entry whose
    /// flag can hide an edit from it, such as one a sparse checkout skips, or with a conflict, is
    /// never kept either, because a reader that takes it would miss that edit.
    fn keep(
        &mut self,
        repo: &Repo,
        reading: Reading,
        listed: LsFiles,
        looked: bool,
    ) -> Arc<LsFiles> {
        let listed = Arc::new(listed);
        let whole = matches!(
            crate::git::diff::require_complete_index(&listed.tracked),
            Ok(None)
        );
        let Some(identity) = reading.identity.filter(|_| whole) else {
            return listed;
        };
        if repo.index_identity().as_ref() != Some(&identity) {
            return listed;
        }
        let index = repo.index_file();
        let place = |kept: &Kept| kept.top == repo.top && kept.index == index;
        let newer = |kept: &Kept| kept.identity == identity && kept.began > reading.began;
        if self.kept.iter().any(|kept| place(kept) && newer(kept)) {
            return listed;
        }
        self.kept.retain(|kept| !place(kept));
        self.kept.push(Kept {
            top: repo.top.clone(),
            index,
            identity,
            began: reading.began,
            mark: reading.mark,
            listed: Arc::clone(&listed),
            looked,
        });
        listed
    }

    /// Ends the turn of the thread that listed `repo`'s checkout, and wakes the readers waiting.
    fn end(&mut self, repo: &Repo) {
        let index = repo.index_file();
        let mine = (self.making.iter()).position(|(at, of)| *at == repo.top && *of == index);
        if let Some(mine) = mine {
            self.making.swap_remove(mine);
        }
        MADE.notify_all();
    }

    /// Waits for a thread that lists a checkout now, until `until` when there is one. `None` when
    /// that time is over.
    fn wait(store: MutexGuard<'static, Self>, until: Option<Instant>) -> Option<Guard> {
        let Some(until) = until else {
            return Some(MADE.wait(store).unwrap_or_else(PoisonError::into_inner));
        };
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        let (store, _) = (MADE.wait_timeout(store, left)).unwrap_or_else(PoisonError::into_inner);
        Some(store)
    }
}

type Guard = MutexGuard<'static, Store>;

/// What a listing reads from: the index file as it was when the listing began, and when that was.
#[derive(Clone)]
pub struct Reading {
    pub(crate) identity: Option<Identity>,
    pub(crate) began: Option<Instant>,
    pub(crate) mark: Mark,
}

/// This thread's turn to list a checkout. A reader that comes meanwhile waits until the turn ends,
/// with a listing kept or without one.
pub struct Turn {
    repo: Repo,
    reading: Reading,
    /// The turn of a look, whose listing the next look does not take.
    looked: bool,
    ended: bool,
}

impl Turn {
    fn begin(repo: &Repo, mut store: Guard, looked: bool) -> Self {
        store.making.push((repo.top.clone(), repo.index_file()));
        let (repo, reading) = (repo.clone(), repo.reading());
        Self {
            repo,
            reading,
            looked,
            ended: false,
        }
    }

    /// Keeps `listed`, which Git read during this turn, for the readers after this one, and ends
    /// the turn.
    pub fn keep(mut self, listed: LsFiles) -> Arc<LsFiles> {
        let mut store = store();
        let reading = self.reading.clone();
        let listed = store.keep(&self.repo, reading, listed, self.looked);
        store.end(&self.repo);
        self.ended = true;
        listed
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        if !self.ended {
            store().end(&self.repo);
        }
    }
}

/// What a look at the checkout starts from.
pub enum ForLook {
    /// A listing that this process made and no look took yet.
    Taken(Arc<LsFiles>),
    /// None: the look asks Git itself, and hands the answer to the readers after it.
    Own(Box<Turn>),
    /// The thread that lists the checkout now did not end in the look's time.
    Late,
}

impl Repo {
    /// The listing this process kept for this checkout, while its index is the file it was read
    /// from.
    pub fn kept_listing(&self) -> Option<Arc<LsFiles>> {
        store().of(self).map(|kept| Arc::clone(&kept.listed))
    }

    /// What a listing that begins now reads from.
    pub fn reading(&self) -> Reading {
        let (mark, began) = (Mark::now(), Some(Instant::now()));
        Reading {
            identity: self.index_identity(),
            began,
            mark,
        }
    }

    /// Keeps `listed`, which another process read from this checkout's index while it was
    /// `read_from`, for the readers that come later in this process, as a listing that began
    /// before any of this process's own.
    pub fn keep_listing(&self, read_from: Option<Identity>, listed: LsFiles) -> Arc<LsFiles> {
        let reading = Reading {
            identity: read_from,
            began: None,
            mark: Mark::BEGINNING,
        };
        store().keep(self, reading, listed, false)
    }

    /// Keeps the listing of a look that took none, for the readers after it, as a reader's own
    /// listing is kept. The next look does not take it.
    pub fn keep_look(&self, reading: Reading, listed: LsFiles) -> Arc<LsFiles> {
        store().keep(self, reading, listed, true)
    }

    /// Keeps a listing that this process read, as a reader's own listing is kept.
    pub(crate) fn keep_read(&self, reading: Reading, listed: LsFiles) -> Arc<LsFiles> {
        store().keep(self, reading, listed, false)
    }

    /// Lists the checkout now, whatever this process kept, for a reader that must see each file as
    /// it is. The readers after it take this listing.
    pub fn list_now(&self) -> fastgate_diag::Result<Arc<LsFiles>> {
        let reading = self.reading();
        let read = |args: &[&str]| self.git(args, &[]).map(|ran| ran.stdout);
        Ok(self.keep_read(reading, LsFiles::read(read)?))
    }

    /// Lists the checkout now, unless this process kept a listing and started nothing since that
    /// may have made or removed a file. For a reader that comes right after a look.
    pub fn list_again(&self) -> fastgate_diag::Result<()> {
        let kept = store().of(self).is_some_and(|kept| kept.mark.quiet());
        if !kept {
            self.list_now()?;
        }
        Ok(())
    }

    /// Lets the next look start from the kept listing though a look took it before, while this
    /// process started nothing since that listing which may have made or removed a file: the look
    /// that confirms the next one lists again and names what anyone else changed.
    pub fn offer_listing(&self) {
        if let Some(kept) = store().of(self).filter(|kept| kept.mark.quiet()) {
            kept.looked = false;
        }
    }

    /// The listing of this checkout that this process keeps, or a new one, which it keeps for the
    /// readers after this one. A reader that comes while another thread lists the checkout waits
    /// for that listing instead of asking Git again.
    pub fn listing(&self) -> fastgate_diag::Result<Arc<LsFiles>> {
        let mut store = store();
        loop {
            if let Some(kept) = store.of(self) {
                return Ok(Arc::clone(&kept.listed));
            }
            if !store.making(self) {
                break;
            }
            store = Store::wait(store, None).expect("a wait without an end");
        }
        let turn = Turn::begin(self, store, false);
        let read = |args: &[&str]| self.git(args, &[]).map(|ran| ran.stdout);
        Ok(turn.keep(LsFiles::read(read)?))
    }

    /// Starts [`Repo::listing`] in a thread, for a process that will need it. The reader that comes
    /// first waits for the rest of it, or lists the checkout itself when the thread did not begin.
    pub fn list_ahead(&self) {
        let repo = self.clone();
        let _ = std::thread::Builder::new().spawn(move || repo.listing());
    }

    /// What a look that a later look confirms starts from: the listing that a reader before it
    /// made, when no look took that listing yet. The confirming look lists anew and names every
    /// file that came or went since this look began, and a file that came between the listing and
    /// this look is one of them, so the listing counts as a look made a moment earlier. A look
    /// that confirms another never comes here, and neither does the look after a run.
    pub fn listing_for_look(&self, until: Instant) -> ForLook {
        let mut store = store();
        loop {
            if let Some(kept) = store.of(self)
                && !kept.looked
            {
                kept.looked = true;
                return ForLook::Taken(Arc::clone(&kept.listed));
            }
            if !store.making(self) {
                return ForLook::Own(Box::new(Turn::begin(self, store, true)));
            }
            match Store::wait(store, Some(until)) {
                Some(again) => store = again,
                None => return ForLook::Late,
            }
        }
    }
}

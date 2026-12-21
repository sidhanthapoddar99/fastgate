//! The listings a process keeps, one for each checkout and index, and the checkouts that a thread
//! lists now. A reader that comes while another thread lists the same checkout waits for that
//! listing, so each moment of a run asks Git once.

use super::LsFiles;
use crate::git::Repo;
use fastgate_base::fs::inspect::Identity;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

/// A listing and the checkout and index it was read from.
struct Kept {
    top: PathBuf,
    index: PathBuf,
    identity: Identity,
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

    /// Keeps `listed` in the place of the listing of an older index.
    fn keep(&mut self, repo: &Repo, identity: Identity, listed: &Arc<LsFiles>, looked: bool) {
        let index = repo.index_file();
        (self.kept).retain(|kept| kept.top != repo.top || kept.index != index);
        self.kept.push(Kept {
            top: repo.top.clone(),
            index,
            identity,
            listed: Arc::clone(listed),
            looked,
        });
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

/// Keeps `listed`, which Git read from the index while it was `read_from`, for the readers after
/// this one. A listing with an entry whose flag can hide an edit from it, such as one a sparse
/// checkout skips, or with a conflict, is never kept, because a reader that takes it would miss
/// that edit. Without `read_from`, which says that the index changed or was missing meanwhile,
/// nothing is kept either.
fn keep_whole(
    repo: &Repo,
    read_from: Option<Identity>,
    listed: LsFiles,
    looked: bool,
) -> Arc<LsFiles> {
    let listed = Arc::new(listed);
    let whole = matches!(
        crate::git::diff::require_complete_index(&listed.tracked),
        Ok(None)
    );
    if let Some(identity) = read_from
        && whole
    {
        store().keep(repo, identity, &listed, looked);
    }
    listed
}

/// This thread's turn to list a checkout. A reader that comes meanwhile waits until the turn ends,
/// with a listing kept or without one.
pub struct Turn {
    repo: Repo,
    /// The turn of a look, whose listing the next look does not take.
    looked: bool,
}

impl Turn {
    fn begin(repo: &Repo, mut store: Guard, looked: bool) -> Self {
        store.making.push((repo.top.clone(), repo.index_file()));
        let repo = repo.clone();
        Self { repo, looked }
    }

    /// Keeps `listed`, which Git read from the index while it was `read_from`, for the readers
    /// after this one, and ends the turn.
    pub fn keep(self, read_from: Option<Identity>, listed: LsFiles) -> Arc<LsFiles> {
        keep_whole(&self.repo, read_from, listed, self.looked)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let (top, index) = (&self.repo.top, self.repo.index_file());
        let mut store = store();
        let mine = (store.making.iter()).position(|(at, of)| at == top && *of == index);
        if let Some(mine) = mine {
            store.making.swap_remove(mine);
        }
        MADE.notify_all();
    }
}

/// What a look at the checkout starts from.
pub enum ForLook {
    /// A listing that this process made and no look took yet.
    Taken(Arc<LsFiles>),
    /// None: the look asks Git itself, and hands the answer to the readers after it.
    Own(Turn),
    /// The thread that lists the checkout now did not end in the look's time.
    Late,
}

impl Repo {
    /// The listing this process kept for this checkout, while its index is the file it was read
    /// from.
    pub fn kept_listing(&self) -> Option<Arc<LsFiles>> {
        store().of(self).map(|kept| Arc::clone(&kept.listed))
    }

    /// Keeps `listed`, which Git read from the index while it was `read_from`, for the readers that
    /// come later in this process. It replaces the listing of an older index. Without
    /// `read_from`, which says that the index changed or was missing meanwhile, nothing is kept.
    /// Every listing read in another process enters here, so it is taken only while this
    /// checkout's index is still the file it was read from.
    pub fn keep_listing(&self, read_from: Option<Identity>, listed: LsFiles) -> Arc<LsFiles> {
        let listed = Arc::new(listed);
        if let Some(identity) = read_from {
            store().keep(self, identity, &listed, false);
        }
        listed
    }

    /// Keeps the listing of a look that took none, for the readers after it, as a reader's own
    /// listing is kept. The next look does not take it.
    pub fn keep_look(&self, read_from: Option<Identity>, listed: LsFiles) -> Arc<LsFiles> {
        keep_whole(self, read_from, listed, true)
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
        let read_from = self.index_identity();
        let read = |args: &[&str]| self.git(args, &[]).map(|ran| ran.stdout);
        Ok(turn.keep(read_from, LsFiles::read(read)?))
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
                return ForLook::Own(Turn::begin(self, store, true));
            }
            match Store::wait(store, Some(until)) {
                Some(again) => store = again,
                None => return ForLook::Late,
            }
        }
    }
}

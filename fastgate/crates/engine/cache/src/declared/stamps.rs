//! The stamps that the snapshots of one moment share, so that no file is stamped twice.

use super::{Listing, refusal};
use crate::Unkeyable;
use crate::input::{InputKind, InputStamp, recheck_input};
use crate::probe;
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Instant;

type StampKey = (PathBuf, PathBuf, InputKind);
pub(crate) type StampCell = Arc<OnceLock<Result<InputStamp, Unkeyable>>>;

/// The inputs one snapshot claimed: those it was first to register (`owned`) and those another
/// snapshot already registered (`shared`), plus a turn index that spreads concurrent helpers
/// across `shared`.
pub(super) struct Claimed {
    pub(super) owned: Vec<(PathBuf, InputKind, StampCell)>,
    pub(super) shared: Vec<(PathBuf, InputKind, StampCell)>,
    pub(super) turn: usize,
}

/// The cells below one resolved root, found by hash: in an order, each search would compare the
/// path with several others part by part, while the other snapshots wait for the lock.
type Cells = HashMap<(PathBuf, InputKind), StampCell>;

/// One cell per resolved root, path and kind.
#[derive(Default)]
pub struct Stamps {
    cells: Mutex<HashMap<PathBuf, Cells>>,
    /// Counts snapshots that share cells already registered by another snapshot, so concurrent
    /// helpers enter the shared list from different offsets instead of queuing on one cell.
    shared_turns: AtomicUsize,
    /// The inputs whose look had no answer in its time. A second look would only take one more
    /// worker, because it waits for the first one.
    silent: Mutex<BTreeSet<StampKey>>,
    #[cfg(test)]
    calls: AtomicUsize,
}

impl Stamps {
    /// Registers cells for `inputs` under one lock, splitting the ones this snapshot claimed first
    /// from the ones already registered by another snapshot.
    pub(super) fn claim(&self, root: &Path, inputs: Vec<(PathBuf, InputKind)>) -> Claimed {
        let mut owned = Vec::new();
        let mut shared = Vec::new();
        {
            let mut cells = self.cells.lock().unwrap_or_else(PoisonError::into_inner);
            let cells = cells.entry(root.to_owned()).or_default();
            for input in inputs {
                if let Some(cell) = cells.get(&input) {
                    shared.push((input.0, input.1, Arc::clone(cell)));
                } else {
                    let cell = StampCell::default();
                    cells.insert(input.clone(), Arc::clone(&cell));
                    owned.push((input.0, input.1, cell));
                }
            }
        }
        let turn = if shared.is_empty() {
            0
        } else {
            self.shared_turns.fetch_add(1, Ordering::Relaxed)
        };
        Claimed {
            owned,
            shared,
            turn,
        }
    }

    /// The one cell of `path` at this moment.
    pub(crate) fn cell(&self, root: &Path, path: PathBuf, kind: InputKind) -> StampCell {
        let mut cells = self.cells.lock().unwrap_or_else(PoisonError::into_inner);
        let cells = cells.entry(root.to_owned()).or_default();
        Arc::clone(cells.entry((path, kind)).or_default())
    }

    /// What a look of this moment saw at `path`, when there was one. It registers nothing.
    pub(crate) fn seen(&self, root: &Path, path: PathBuf, kind: InputKind) -> Option<[u8; 32]> {
        let cells = self.cells.lock().unwrap_or_else(PoisonError::into_inner);
        let stamp = cells.get(root)?.get(&(path, kind))?.get()?;
        stamp.as_ref().ok().map(|stamp| *stamp.digest())
    }

    /// Remembers that the look at `path` had no answer in its time.
    pub(crate) fn mark_silent(&self, root: &Path, path: PathBuf, kind: InputKind) {
        let mut silent = self.silent.lock().unwrap_or_else(PoisonError::into_inner);
        silent.insert((root.to_owned(), path, kind));
    }

    /// Whether the look at `path` had no answer in its time, and `cell`, its cell, still has none.
    pub(crate) fn is_silent(
        &self,
        root: &Path,
        path: PathBuf,
        kind: InputKind,
        cell: &StampCell,
    ) -> bool {
        let silent = self.silent.lock().unwrap_or_else(PoisonError::into_inner);
        cell.get().is_none() && silent.contains(&(root.to_owned(), path, kind))
    }

    /// Initializes `cell` once for this moment and returns a copy of its result.
    pub(super) fn fill(
        &self,
        cell: &StampCell,
        compute: impl FnOnce() -> Result<InputStamp, Unkeyable>,
    ) -> Result<InputStamp, Unkeyable> {
        cell.get_or_init(|| {
            #[cfg(test)]
            self.calls.fetch_add(1, Ordering::Relaxed);
            compute()
        })
        .clone()
    }

    #[cfg(test)]
    pub(crate) fn calls(&self) -> usize {
        self.calls.load(Ordering::Relaxed)
    }
}

/// Stamps each input, a file of the checkout's list from the index and every other one through the
/// moment's per-input cells. Under one lock, a snapshot claims the cells nobody registered yet and
/// collects the already-registered ones. It stamps its owned cells first, then walks the shared
/// ones in reverse from a spread-out start so concurrent snapshots help finish shared inputs
/// instead of queuing behind a slow owner. Each target checks its own `until` before touching a
/// cell, so one target running out of time never fails another.
pub(super) fn snapshot(
    inputs: impl Iterator<Item = (PathBuf, InputKind)>,
    requested_root: &Path,
    listing: &Listing<'_>,
    until: Instant,
) -> Result<Vec<InputStamp>, Unkeyable> {
    let _timer = fastgate_base::trace::span("cache_input_stamps");
    let root = listing.root();
    let keys: BTreeSet<(PathBuf, InputKind)> = inputs
        .map(|(path, kind)| {
            let path = match path.strip_prefix(requested_root) {
                Ok(relative) => root.join(relative),
                Err(_) => path,
            };
            (path, kind)
        })
        .collect();
    let mut stamps = BTreeSet::new();
    let mut beside = Vec::new();
    for (path, kind) in keys {
        match listed(listing, &path, kind, None)? {
            Some(stamp) => drop(stamps.insert(stamp)),
            None => beside.push((path, kind)),
        }
    }
    let claimed = listing.stamps.claim(root, beside);
    for (path, kind, cell) in claimed.owned {
        stamps.insert(stamp_cell(&path, kind, &cell, listing, until)?);
    }
    let shared_len = claimed.shared.len();
    if shared_len > 0 {
        let start = reverse_start(shared_len, claimed.turn);
        for offset in 0..shared_len {
            let index = (start + shared_len - offset) % shared_len;
            let (path, kind, cell) = &claimed.shared[index];
            stamps.insert(stamp_cell(path, *kind, cell, listing, until)?);
        }
    }
    Ok(stamps.into_iter().collect())
}

/// The stamp of a file that the checkout's index answers for, by its path from the project's
/// folder, which is the same in every worktree.
fn listed(
    listing: &Listing<'_>,
    path: &Path,
    kind: InputKind,
    late: Option<Instant>,
) -> Result<Option<InputStamp>, Unkeyable> {
    let content = matches!(
        kind,
        InputKind::Content | InputKind::NativeContent | InputKind::Named
    );
    let top = listing.files().root();
    let Some(inside) = path.strip_prefix(top).ok().filter(|_| content) else {
        return Ok(None);
    };
    let stamp = listing.files().stamp(inside, kind, late)?;
    let prefix = Path::new(&listing.place.repo.prefix);
    Ok(stamp.map(|stamp| stamp.at(from_project(inside, prefix).into_owned())))
}

/// The path from the project's folder `prefix` of the file at `inside`, both relative to the
/// checkout's top. It is the same in every worktree.
pub(crate) fn from_project<'p>(inside: &'p Path, prefix: &Path) -> Cow<'p, Path> {
    match inside.strip_prefix(prefix) {
        Ok(own) => Cow::Borrowed(own),
        Err(_) => {
            let up = prefix.components().map(|_| "..").collect::<PathBuf>();
            Cow::Owned(up.join(inside))
        }
    }
}

fn stamp_cell(
    path: &Path,
    kind: InputKind,
    cell: &StampCell,
    listing: &Listing<'_>,
    until: Instant,
) -> Result<InputStamp, Unkeyable> {
    probe::remaining(until).map_err(|_| refusal("the declared input check timed out"))?;
    let root = listing.root();
    listing.stamps.fill(cell, || {
        if listing.files().is_scoped()
            && let Some(stamp) = listed(listing, path, kind, Some(until))?
        {
            return Ok(stamp);
        }
        let key = path.strip_prefix(root).unwrap_or(path);
        let hint = listing.place.hints.get(&(key.to_owned(), kind));
        recheck_input(root, path.to_path_buf(), kind, hint)
            .map(|stamp| stamp.relative_to(root))
            .map_err(|_| refusal("a declared input could not be fingerprinted"))
    })
}

/// Starting index for a reverse walk over `len` shared cells. Turn 0 starts at the far end
/// (`len - 1`) from the owner; later turns split the remaining spans so up to eight concurrent
/// readers do not queue on the same cell.
fn reverse_start(len: usize, turn: usize) -> usize {
    const FRACS: [(usize, usize); 8] = [
        (0, 1),
        (1, 2),
        (1, 4),
        (3, 4),
        (1, 8),
        (5, 8),
        (3, 8),
        (7, 8),
    ];
    let (num, den) = FRACS[turn % FRACS.len()];
    len - 1 - (len * num) / den
}

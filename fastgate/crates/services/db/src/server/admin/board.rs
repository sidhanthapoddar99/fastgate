//! Waiting for the first of some file-locked places to be let go, with at most one thread of this
//! process blocked on each place however many callers wait, and an end at each caller's deadline.
//!
//! A caller that finds every place taken registers its want on the board. For each wanted place
//! that no thread watches yet, one thread blocks on the place's lock in the kernel. When it gets
//! the lock it leaves it on the board for a caller that still wants it, or lets it go at once when
//! none does. Callers wait on a condition variable, so a caller's wait ends when a place is let go
//! or at its deadline, and a caller that leaves takes its want with it.

use crate::lock::{self, Held, Mode};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard};
use std::time::Instant;

#[derive(Default)]
struct Board {
    /// How many callers want each place now.
    wanted: BTreeMap<PathBuf, usize>,
    /// The places a thread of this process blocks on now.
    watched: BTreeSet<PathBuf>,
    /// Places a watcher got, left for a caller.
    freed: BTreeMap<PathBuf, Held>,
    /// Why a watcher could not wait, for the callers that want its place.
    failed: BTreeMap<PathBuf, String>,
    /// How many watcher threads each place has had, for tests.
    #[cfg(test)]
    started: BTreeMap<PathBuf, usize>,
}

static BOARD: LazyLock<(Mutex<Board>, Condvar)> =
    LazyLock::new(|| (Mutex::new(Board::default()), Condvar::new()));

fn board() -> MutexGuard<'static, Board> {
    BOARD
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Ends a caller's want, whatever way its wait ends, and lets go a freed place nobody wants now.
struct Want<'a>(&'a [PathBuf]);

impl Drop for Want<'_> {
    fn drop(&mut self) {
        let mut board = board();
        for place in self.0 {
            let left = board.wanted.get_mut(place).map(|n| {
                *n -= 1;
                *n
            });
            if left == Some(0) {
                board.wanted.remove(place);
                board.freed.remove(place);
                board.failed.remove(place);
            }
        }
    }
}

/// The first of `places` let go, or `None` when `until` came first.
pub(super) fn first_freed(places: &[PathBuf], until: Option<Instant>) -> io::Result<Option<Held>> {
    let mut wanting = board();
    for place in places {
        *wanting.wanted.entry(place.clone()).or_default() += 1;
    }
    drop(wanting);
    // Declared before the guard, so the guard is let go before the want ends, which locks again.
    let _want = Want(places);
    let mut board = board();
    loop {
        if let Some(held) = places.iter().find_map(|p| board.freed.remove(p)) {
            watch(&mut board, places);
            return Ok(Some(held));
        }
        if let Some(why) = places.iter().find_map(|p| board.failed.get(p)) {
            return Err(io::Error::other(why.clone()));
        }
        watch(&mut board, places);
        board = match until {
            None => BOARD.1.wait(board).unwrap_or_else(|p| p.into_inner()),
            Some(until) => {
                let Some(left) = until.checked_duration_since(Instant::now()) else {
                    return Ok(None);
                };
                let woken = BOARD.1.wait_timeout(board, left);
                woken.unwrap_or_else(|p| p.into_inner()).0
            }
        };
    }
}

/// Starts a watcher on each of `places` that is wanted and neither watched nor freed.
fn watch(board: &mut Board, places: &[PathBuf]) {
    for place in places {
        let idle = !board.watched.contains(place) && !board.freed.contains_key(place);
        if idle && board.wanted.contains_key(place) {
            board.watched.insert(place.clone());
            #[cfg(test)]
            {
                *board.started.entry(place.clone()).or_default() += 1;
            }
            let place = place.clone();
            std::thread::spawn(move || watcher(&place));
        }
    }
}

fn watcher(place: &Path) {
    let taken = wait_for(place);
    let mut board = board();
    board.watched.remove(place);
    if board.wanted.contains_key(place) {
        match taken {
            Ok(held) => drop(board.freed.insert(place.to_owned(), held)),
            Err(e) => drop(board.failed.insert(place.to_owned(), e.to_string())),
        }
    }
    BOARD.1.notify_all();
}

/// The place at `path`, once its holder lets it go. A signal that ends the wait early waits again.
fn wait_for(path: &Path) -> io::Result<Held> {
    loop {
        match lock::acquire_removable(path, Mode::Exclusive) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            taken => return taken,
        }
    }
}

/// Of `places`, how many a thread of this process blocks on now, and how many watcher threads
/// they have had in all, for tests. Only the given places count, so tests that wait on other
/// places in the same process change neither number.
#[cfg(test)]
pub(super) fn watchers(places: &[PathBuf]) -> (usize, usize) {
    let board = board();
    let watched = places.iter().filter(|p| board.watched.contains(*p)).count();
    let started = places.iter().filter_map(|p| board.started.get(p)).sum();
    (watched, started)
}

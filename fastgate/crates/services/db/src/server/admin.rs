//! Bound the broker's management traffic before it opens TCP connections.
//!
//! Two places serve the management database. One permits a secondary connection for schema
//! preparation and scanning. One is held for a template builder's own PostgreSQL client.
//!
//! The places are for connections that no reservation counts. The rooms of the cases leave one
//! connection for each of them out ([`OWN_CONNECTIONS`]), and every connection beyond them could
//! take one that a case was promised. The room a case reserves counts one connection
//! for the broker, so a connection that works for one case leaves its place once that room is
//! reserved, the first drop of its copy opens on that room, and a place is held again before the
//! room is returned ([`crate::capacity::take`] and [`crate::capacity::give_back`]). As many copies
//! are then made and dropped at once as cases run, and a place is held only while a case asks for
//! its room or returns it.

use crate::lock::{self, Held, Mode};
use std::cell::Cell;
use std::io;
use std::path::PathBuf;
use std::time::Instant;

pub(super) const SLOTS: u32 = 4;

/// Every connection that no reservation counts: the places, and the idle watcher's in the container.
pub(crate) const OWN_CONNECTIONS: u32 = SLOTS + 1;

#[derive(Clone, Copy)]
pub(crate) enum Traffic {
    Management,
    Schema,
    Builder,
}

mod board;
mod gone;
pub(crate) use gone::remove_gone;

thread_local! {
    /// The deadline of the target whose database work runs on this thread, if any.
    static DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Runs `work` with every wait on this thread for a broker place or a template build ending at
/// `until`: the one deadline of the work, such as the target's for its open or a cleanup's own
/// grace for its close. It outranks the deadline a call names itself, such as the one a run file
/// keeps, so a probe, a room check or a drop under a cleanup never fails for a deadline that
/// already passed. A scope inside another sets its own, as a failed open's cleanup does.
pub(crate) fn within<T>(until: Option<Instant>, work: impl FnOnce() -> T) -> T {
    struct Restore(Option<Instant>);
    impl Drop for Restore {
        fn drop(&mut self) {
            DEADLINE.set(self.0);
        }
    }
    let _restore = Restore(DEADLINE.replace(until));
    work()
}

/// The deadline of the work on this thread, or a minute from now for work that has none.
pub(crate) fn deadline() -> Instant {
    let own = DEADLINE.get();
    own.unwrap_or_else(|| Instant::now() + std::time::Duration::from_secs(60))
}

/// A place for `traffic` on the server at `port`. When every place is taken, waits until one is
/// let go or until `until`, the waiting target's deadline, and then fails with an error that says
/// so. No holder waits for a place while it holds the server's admissions lock, so the wait cannot
/// close a circle.
pub(crate) fn take(port: u16, traffic: Traffic, until: Option<Instant>) -> io::Result<Held> {
    let directory = lock::admission_dir()?;
    let slots = match traffic {
        Traffic::Management => 0..2,
        Traffic::Schema => 2..3,
        Traffic::Builder => 3..SLOTS,
    };
    let places: Vec<PathBuf> = slots
        .map(|index| directory.join(format!("postgres-{port}-{index}.lock")))
        .collect();
    let waited = "until the target's deadline for one of the test server's own connections, which \
                  other fastgate commands held";
    first_of(&places, until, waited)
}

/// The turn to build or find the template `name` on the server at `port`. A run that finds another
/// run's build under way waits here, holding none of the broker's places, so other runs' cases go
/// on meanwhile, until the build ends or `until`, the waiting target's deadline; the database's
/// own build lock behind it then answers at once.
pub(crate) fn build_turn(port: u16, name: &str, until: Option<Instant>) -> io::Result<Held> {
    let place = lock::admission_dir()?.join(format!("template-{port}-{name}.lock"));
    if let Some(held) = lock::try_acquire_removable(&place, Mode::Exclusive)? {
        return Ok(held);
    }
    eprintln!("fastgate: waiting for another run to finish building template {name}");
    let waited = format!("until the target's deadline for another run's build of template {name}");
    first_of(&[place], until, &waited)
}

/// The first of `places` free now or let go before `until`, with the wait counted. A deadline that
/// comes first is the error `TimedOut`, saying what was `waited` for.
fn first_of(places: &[PathBuf], until: Option<Instant>, waited: &str) -> io::Result<Held> {
    let until = DEADLINE.get().or(until);
    for place in places {
        if let Some(held) = lock::try_acquire_removable(place, Mode::Exclusive)? {
            return Ok(held);
        }
    }
    let waiting = fastgate_base::waited::DATABASE_BROKER.waiting();
    let held = board::first_freed(places, until);
    drop(waiting);
    held?.ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, format!("waited {waited}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn management_places_are_bounded_and_leave_one_for_the_build() {
        let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        let first = take(port, Traffic::Management, None).unwrap();
        let second = take(port, Traffic::Management, None).unwrap();
        let schema = take(port, Traffic::Schema, None).unwrap();
        let builder = take(port, Traffic::Builder, None).unwrap();
        let directory = lock::admission_dir().unwrap();
        for index in 0..SLOTS {
            let place = directory.join(format!("postgres-{port}-{index}.lock"));
            assert!(
                lock::try_acquire(&place, Mode::Exclusive)
                    .unwrap()
                    .is_none()
            );
        }
        drop(first);
        let again = take(port, Traffic::Management, None).unwrap();
        drop((second, schema, builder, again));
    }

    /// Waits until a thread is blocked on one of the management places of `port`.
    fn until_one_waits(port: u16) {
        let directory = lock::admission_dir().unwrap();
        let blocked = || {
            (0..2).any(|index| {
                let place = directory.join(format!("postgres-{port}-{index}.lock"));
                lock::blocked_waiters(&place).unwrap() > 0
            })
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !blocked() {
            assert!(std::time::Instant::now() < deadline, "no taker waited");
            std::thread::yield_now();
        }
    }

    /// A taker that finds every place taken waits for one, and gets whichever is let go first,
    /// however long it was held, instead of failing after a deadline.
    #[test]
    fn a_taker_waits_for_the_first_place_let_go() {
        let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        let first = take(port, Traffic::Management, None).unwrap();
        let second = take(port, Traffic::Management, None).unwrap();
        let waited = || fastgate_base::waited::DATABASE_BROKER.so_far();
        let before = waited();
        let (sent, taken) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let held = take(port, Traffic::Management, None);
            sent.send(()).unwrap();
            held
        });
        until_one_waits(port);
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(
            taken.try_recv().is_err(),
            "the taker got a place while both were held"
        );
        drop(second);
        taken
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the place let go goes to the waiter");
        let held = waiter.join().unwrap().unwrap();
        assert!(
            waited() >= before + std::time::Duration::from_millis(5),
            "the wait is counted"
        );
        drop((first, held));
    }

    /// A run that waits for another run's template build holds no place meanwhile.
    #[test]
    fn a_wait_for_a_build_holds_no_place() {
        let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        let building = build_turn(port, "fgt_waiting", None).unwrap();
        let (sent, turn) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let held = build_turn(port, "fgt_waiting", None);
            sent.send(()).unwrap();
            held
        });
        let early = turn.recv_timeout(std::time::Duration::from_millis(300));
        assert!(
            early.is_err(),
            "the turn went to a second run during the build"
        );
        let first = take(port, Traffic::Management, None).unwrap();
        let second = take(port, Traffic::Management, None).unwrap();
        drop(building);
        turn.recv_timeout(std::time::Duration::from_secs(30))
            .expect("the turn goes to the waiter once the build ends");
        drop((first, second, waiter.join().unwrap().unwrap()));
    }

    /// However many takers wait, one thread of the process blocks on each place, so a burst of
    /// retries never runs the process out of threads or files; each taker still gets a place.
    /// It counts only the watchers of this test's own places, so other tests that wait in the
    /// same process at the same time cannot change its numbers.
    #[test]
    fn many_takers_share_one_watcher_per_place() {
        let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        let held = [
            take(port, Traffic::Management, None).unwrap(),
            take(port, Traffic::Management, None).unwrap(),
        ];
        let directory = lock::admission_dir().unwrap();
        let places: Vec<PathBuf> = (0..2)
            .map(|index| directory.join(format!("postgres-{port}-{index}.lock")))
            .collect();
        let (sent, got) = std::sync::mpsc::channel();
        let takers: Vec<_> = (0..20)
            .map(|_| {
                let sent = sent.clone();
                std::thread::spawn(move || {
                    let place = take(port, Traffic::Management, None).unwrap();
                    sent.send(()).unwrap();
                    drop(place);
                })
            })
            .collect();
        until_one_waits(port);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while board::watchers(&places).0 < 2 {
            assert!(
                std::time::Instant::now() < deadline,
                "no watcher on each place"
            );
            std::thread::yield_now();
        }
        assert_eq!(
            board::watchers(&places),
            (2, 2),
            "20 takers of two places start one watcher on each"
        );
        drop(held);
        for _ in 0..20 {
            got.recv_timeout(std::time::Duration::from_secs(30))
                .expect("every taker gets a place in turn");
        }
        takers.into_iter().for_each(|t| t.join().unwrap());
    }

    /// A wait ends at the waiting target's deadline, with an error that names what it waited
    /// for, and leaves the place to the next taker.
    #[test]
    fn a_wait_ends_at_the_targets_deadline() {
        let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        let first = take(port, Traffic::Management, None).unwrap();
        let second = take(port, Traffic::Management, None).unwrap();
        let soon = || Some(std::time::Instant::now() + std::time::Duration::from_millis(200));
        let late = take(port, Traffic::Management, soon()).unwrap_err();
        assert_eq!(late.kind(), io::ErrorKind::TimedOut);
        assert!(
            late.to_string()
                .contains("the test server's own connections"),
            "{late}"
        );
        let building = build_turn(port, "fgt_hung", None).unwrap();
        let late = build_turn(port, "fgt_hung", soon()).unwrap_err();
        assert_eq!(late.kind(), io::ErrorKind::TimedOut);
        assert!(
            late.to_string().contains("build of template fgt_hung"),
            "{late}"
        );
        drop((second, building));
        let next = take(port, Traffic::Management, soon()).expect("the place freed goes on");
        let late = within(soon(), || take(port, Traffic::Management, None)).unwrap_err();
        assert_eq!(
            late.kind(),
            io::ErrorKind::TimedOut,
            "a scoped deadline holds"
        );
        drop((first, next));
    }

    /// A cleanup's own deadline is the one every step under it reads, even a step whose run file
    /// still names the target's deadline that has passed.
    #[test]
    fn a_scoped_deadline_outranks_an_expired_one() {
        let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        let busy = (
            take(port, Traffic::Management, None).unwrap(),
            take(port, Traffic::Management, None).unwrap(),
        );
        let passed = std::time::Instant::now();
        let grace = Some(passed + std::time::Duration::from_secs(60));
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            let done = &done;
            let cleanup = scope.spawn(move || {
                let taken = within(grace, || take(port, Traffic::Management, Some(passed)));
                done.store(true, std::sync::atomic::Ordering::Release);
                taken
            });
            let directory = lock::admission_dir().unwrap();
            let waiting = || {
                (0..2).any(|index| {
                    let place = directory.join(format!("postgres-{port}-{index}.lock"));
                    lock::blocked_waiters(&place).unwrap() > 0
                })
            };
            while !waiting() && !done.load(std::sync::atomic::Ordering::Acquire) {
                std::thread::yield_now();
            }
            drop(busy);
            cleanup
                .join()
                .unwrap()
                .expect("the cleanup waited within its own deadline");
        });
    }
}

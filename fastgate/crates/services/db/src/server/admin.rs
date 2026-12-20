//! Bound the broker's management traffic before it opens TCP connections.
//!
//! Two places serve the management database. One permits a secondary connection for schema
//! preparation and scanning. One is held for a template builder's own PostgreSQL client.

use crate::lock::{self, Held, Mode};
use std::io;
use std::path::PathBuf;
use std::time::Instant;

pub(super) const SLOTS: u32 = 4;

#[derive(Clone, Copy)]
pub(crate) enum Traffic {
    Management,
    Schema,
    Builder,
}

/// A place for `traffic` on the server at `port`. When every place is taken, waits until one is
/// let go, however long: each holder runs a few statements, or a build that other runs wait for
/// anyway, so the wait ends, and a run that stops for contention alone tests nothing. No holder
/// waits for a place while it holds the server's admissions lock, so the wait cannot close a circle.
pub(crate) fn take(port: u16, traffic: Traffic) -> io::Result<Held> {
    let directory = lock::admission_dir()?;
    let slots = match traffic {
        Traffic::Management => 0..2,
        Traffic::Schema => 2..3,
        Traffic::Builder => 3..SLOTS,
    };
    let places: Vec<PathBuf> = slots
        .map(|index| directory.join(format!("postgres-{port}-{index}.lock")))
        .collect();
    for place in &places {
        if let Some(held) = lock::try_acquire(place, Mode::Exclusive)? {
            return Ok(held);
        }
    }
    let started = Instant::now();
    let held = first_freed(places);
    fastgate_base::waited::DATABASE_BROKER.add(started.elapsed());
    held
}

/// The turn to build or find the template `name` on the server at `port`. A run that finds another
/// run's build under way waits here, holding none of the broker's places, so other runs' cases go
/// on meanwhile; the database's own build lock behind it then answers at once.
pub(crate) fn build_turn(port: u16, name: &str) -> io::Result<Held> {
    let path = lock::admission_dir()?.join(format!("template-{port}-{name}.lock"));
    if let Some(held) = lock::try_acquire(&path, Mode::Exclusive)? {
        return Ok(held);
    }
    eprintln!("fastgate: waiting for another run to finish building template {name}");
    let started = Instant::now();
    let held = wait_for(&path);
    fastgate_base::waited::DATABASE_BROKER.add(started.elapsed());
    held
}

/// The first of `places` let go, waited for in the kernel: one thread blocks on each place, and a
/// place freed after the first is let go again at once, because nobody receives it.
fn first_freed(places: Vec<PathBuf>) -> io::Result<Held> {
    if let [only] = places.as_slice() {
        return wait_for(only);
    }
    let (freed, first) = std::sync::mpsc::channel();
    for place in places {
        let freed = freed.clone();
        std::thread::spawn(move || {
            let _ = freed.send(wait_for(&place));
        });
    }
    drop(freed);
    let mut failed = None;
    for taken in first {
        match taken {
            Ok(held) => return Ok(held),
            Err(e) => failed = Some(e),
        }
    }
    Err(failed.unwrap_or_else(|| io::Error::other("no place to wait on")))
}

/// The place at `path`, once its holder lets it go. A signal that ends the wait early waits again.
fn wait_for(path: &std::path::Path) -> io::Result<Held> {
    loop {
        match lock::acquire(path, Mode::Exclusive) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            taken => return taken,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn management_places_are_bounded_and_leave_one_for_the_build() {
        let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        let first = take(port, Traffic::Management).unwrap();
        let second = take(port, Traffic::Management).unwrap();
        let schema = take(port, Traffic::Schema).unwrap();
        let builder = take(port, Traffic::Builder).unwrap();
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
        let again = take(port, Traffic::Management).unwrap();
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
        let first = take(port, Traffic::Management).unwrap();
        let second = take(port, Traffic::Management).unwrap();
        let waited = || fastgate_base::waited::DATABASE_BROKER.ms();
        let before = waited();
        let (sent, taken) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let held = take(port, Traffic::Management);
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
        assert!(waited() >= before + 5, "the wait is counted");
        drop((first, held));
    }

    /// A run that waits for another run's template build holds no place meanwhile.
    #[test]
    fn a_wait_for_a_build_holds_no_place() {
        let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        let building = build_turn(port, "fgt_waiting").unwrap();
        let (sent, turn) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let held = build_turn(port, "fgt_waiting");
            sent.send(()).unwrap();
            held
        });
        let early = turn.recv_timeout(std::time::Duration::from_millis(300));
        assert!(
            early.is_err(),
            "the turn went to a second run during the build"
        );
        let first = take(port, Traffic::Management).unwrap();
        let second = take(port, Traffic::Management).unwrap();
        drop(building);
        turn.recv_timeout(std::time::Duration::from_secs(30))
            .expect("the turn goes to the waiter once the build ends");
        drop((first, second, waiter.join().unwrap().unwrap()));
    }
}

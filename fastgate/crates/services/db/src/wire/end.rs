//! How a connection ends. The server counts one until its process has let go of it, which is a few
//! milliseconds after the client's goodbye, or tens of them on a busy machine. What pays for the
//! connection, a place of the broker or the room of a case, is given on only then.
//!
//! For a place, the end of the stream shows that. An end waits for it, but not for long: what
//! waits longer goes on on a thread of its own, which holds the place until the server lets go. A
//! room is given on only after the server itself was asked who is left in it ([`crate::room`]), so
//! a connection of a room may end unseen.

use super::frame::message;
use super::{Conn, PgError, Stream};
use crate::lock::Held;
use fastgate_base::sync::lock;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long one end waits for the server.
const LIMIT: Duration = Duration::from_secs(1);
/// The same where the connection's end must be seen.
const LONG: Duration = Duration::from_secs(10);
/// How long a place waits for the end of its connection. A server that lets none go in that time
/// hangs or is gone without a word, and its places must not stay taken for as long as a run goes
/// on. One that hangs for longer can so exceed its connections by one, which is accepted.
const GIVE_UP: Duration = Duration::from_secs(60);
/// How often a wait for a case's whole time asks whether the run stops.
const LOOK: Duration = Duration::from_millis(200);

/// Where the end of a connection stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum End {
    Open,
    /// The client said goodbye.
    Leaving,
    /// The server let go of it, or a thread waits for that.
    Over,
    /// The server did not let go of it in time.
    Late,
}

/// The sign-ins in a copy's room that failed and that the server had not let go of, each with the
/// copy's name. The server shows no name for a connection that never signed in, so only its stream
/// tells of its end. The end of this process ends every one of them.
static SIGN_INS: Mutex<Vec<(String, Box<dyn Stream>)>> = Mutex::new(Vec::new());

/// Whether every failed sign-in in the room of the copy `room` has ended, waited for until `until`.
pub(crate) fn sign_ins_ended(room: &str, until: Instant) -> bool {
    let mut left: Vec<_> = lock(&SIGN_INS)
        .extract_if(.., |(name, _)| name == room)
        .collect();
    left.retain_mut(|(_, stream)| {
        !gone(
            &mut **stream,
            until.saturating_duration_since(Instant::now()),
        )
    });
    let ended = left.is_empty();
    lock(&SIGN_INS).extend(left);
    ended
}

impl Conn {
    /// Says goodbye without waiting for the end, for a connection whose work is done while that of
    /// another goes on. Its own end is waited for as before.
    pub(crate) fn part(&mut self) {
        if self.end == End::Open {
            let _ = self.stream.write_all(&message(b'X', &[]));
            self.end = End::Leaving;
        }
    }

    /// The connection, unless it said goodbye. One that did is ended here, as by a drop.
    pub(crate) fn unless_parted(self) -> Option<Self> {
        match self.end {
            End::Open => Some(self),
            _ => None,
        }
    }

    /// Ends the connection, and fails unless the server let go of it. For a connection that its
    /// copy's own limit counts, so whoever uses the copy next may need it.
    pub(crate) fn end(self) -> Result<(), PgError> {
        self.end_by(Instant::now() + LONG)
    }

    /// Ends a connection that made a copy, before the case gets it. A server too busy to let go
    /// is no reason to refuse the case, so this waits for as long as the case itself may take, and
    /// holds nothing meanwhile but the case's own room.
    pub(crate) fn end_before_the_case(self) -> Result<(), PgError> {
        self.end_by(crate::server::admin::deadline())
    }

    fn end_by(mut self, until: Instant) -> Result<(), PgError> {
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if self.let_go(left.min(LOOK)) {
                return Ok(());
            }
            if left <= LOOK || fastgate_exec::process::owned::stopping() {
                return Err(PgError::Io("the server did not end a connection".into()));
            }
            self.end = End::Leaving;
        }
    }

    /// Ends a connection that holds a place, and does not wait for the server.
    pub(crate) fn end_later(mut self) {
        self.part();
        self.go_on_later(GIVE_UP);
    }

    /// Whether the server let go of the connection within `limit`, waited for once.
    fn let_go(&mut self, limit: Duration) -> bool {
        self.part();
        if self.end == End::Leaving {
            self.end = match gone(&mut *self.stream, limit) {
                true => End::Over,
                false => End::Late,
            };
        }
        self.end == End::Over
    }

    /// Ends a connection whose sign-in failed. One that the room `room` pays for is kept until its
    /// end is seen, because the server cannot be asked for it by name.
    pub(super) fn never_named(mut self, room: &str) {
        if self.place.is_none() && self.place_at.is_some() && !self.let_go(LIMIT) {
            self.end = End::Over;
            lock(&SIGN_INS).push((room.to_owned(), self.take_stream()));
        }
    }

    fn take_stream(&mut self) -> Box<dyn Stream> {
        std::mem::replace(&mut self.stream, Box::new(io::empty()))
    }

    /// Waits for the server on a thread of its own, at most for `limit`, with the place the
    /// connection holds. The places bound how many such threads there are at once.
    fn go_on_later(&mut self, limit: Duration) {
        self.end = End::Over;
        let Some(place) = self.place.take() else {
            return;
        };
        let ending = Ending(self.take_stream(), place);
        let given = Arc::new(Mutex::new(Some(ending)));
        let taken = Arc::clone(&given);
        let end = move || {
            let ending = lock(&taken).take();
            ending.into_iter().for_each(|ending| ending.wait(limit));
        };
        let started = std::thread::Builder::new()
            .name("database-connection-end".into())
            .spawn(end);
        if started.is_err()
            && let Some(ending) = lock(&given).take()
        {
            ending.wait(limit);
        }
    }
}

/// A connection that said goodbye, and the place it holds.
struct Ending(Box<dyn Stream>, Held);

impl Ending {
    fn wait(self, limit: Duration) {
        let Self(mut stream, place) = self;
        gone(&mut *stream, limit);
        drop((stream, place));
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        // A panic waits for nothing.
        self.part();
        if self.end != End::Over && (std::thread::panicking() || !self.let_go(LIMIT)) {
            self.go_on_later(GIVE_UP);
        }
    }
}

/// Whether the server closed `stream` before `limit` had passed.
fn gone(stream: &mut dyn Stream, limit: Duration) -> bool {
    let until = Instant::now() + limit;
    let mut rest = [0; 1024];
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        let _ = stream.wait_at_most(left);
        match stream.read(&mut rest) {
            Ok(0) => return true,
            Ok(_) => {}
            Err(e) => match e.kind() {
                io::ErrorKind::WouldBlock
                | io::ErrorKind::TimedOut
                | io::ErrorKind::Interrupted => {}
                _ => return true,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lock::{Mode, acquire, try_acquire};
    use std::net::{TcpListener, TcpStream};
    use std::path::Path;

    const LOOK: Duration = Duration::from_millis(50);

    /// A connection that holds the place at `path`, and the server's side of it.
    fn placed(path: &Path) -> (Conn, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a listener");
        let client = TcpStream::connect(listener.local_addr().unwrap()).expect("connects");
        let conn = Conn {
            stream: Box::new(client),
            place: Some(acquire(path, Mode::Exclusive).expect("the place")),
            place_at: None,
            end: End::Open,
        };
        (conn, listener.accept().expect("accepts").0)
    }

    fn free(path: &Path) -> bool {
        try_acquire(path, Mode::Exclusive).expect("asked").is_some()
    }

    fn comes_back(path: &Path) {
        crate::test_fixture::wait_until(
            || free(path).then_some(()),
            || "the place did not come back".into(),
        );
    }

    /// Reads the client's goodbye.
    fn goodbye(server: &mut TcpStream) {
        let mut said = [0; 5];
        io::Read::read_exact(server, &mut said).expect("a goodbye");
        assert_eq!(said[0], b'X');
    }

    #[test]
    fn a_place_is_given_on_once_the_server_let_go() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("place");
        let (conn, mut server) = placed(&path);
        std::thread::scope(|scope| {
            let ending = scope.spawn(|| drop(conn));
            goodbye(&mut server);
            std::thread::sleep(LOOK * 3);
            assert!(!ending.is_finished() && !free(&path));
            drop(server);
            ending.join().unwrap();
            assert!(free(&path));
        });
    }

    /// An end that waited long enough returns with the place still taken, and the place comes back
    /// with the server's answer.
    #[test]
    fn a_place_whose_end_is_not_confirmed_comes_back_when_the_server_lets_go() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("place");
        let (mut conn, mut server) = placed(&path);
        assert!(!conn.let_go(LOOK));
        let began = Instant::now();
        drop(conn);
        assert!(began.elapsed() < LIMIT, "waited once");
        assert!(!free(&path));
        io::Write::write_all(&mut server, b"late").expect("sent");
        assert!(!free(&path));
        drop(server);
        comes_back(&path);
    }

    /// A connection whose work is done holds its place until the server lets go, and its owner goes
    /// on at once.
    #[test]
    fn an_end_that_nobody_waits_for_keeps_its_place_until_the_server_lets_go() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("place");
        let (conn, mut server) = placed(&path);
        conn.end_later();
        goodbye(&mut server);
        std::thread::sleep(LOOK);
        assert!(!free(&path));
        drop(server);
        comes_back(&path);
    }

    /// A server that hangs, or that is gone without a word, does not keep a place for good.
    #[test]
    fn a_place_comes_back_from_a_server_that_never_answers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("place");
        let (mut conn, server) = placed(&path);
        conn.part();
        conn.go_on_later(LOOK);
        drop(conn);
        comes_back(&path);
        drop(server);
    }

    #[test]
    fn a_panic_waits_for_no_end_and_gives_no_place_on_early() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("place");
        let (conn, mut server) = placed(&path);
        let began = Instant::now();
        let panicked = std::thread::spawn(move || {
            let _conn = conn;
            panic!("on purpose");
        });
        assert!(panicked.join().is_err());
        assert!(began.elapsed() < LIMIT);
        goodbye(&mut server);
        assert!(!free(&path));
        drop(server);
        comes_back(&path);
    }

    /// A server that keeps talking cannot keep an end waiting: the limit is for all of it.
    #[test]
    fn the_limit_is_one_for_all_that_the_server_still_sends() {
        let dir = tempfile::tempdir().unwrap();
        let (mut conn, mut server) = placed(&dir.path().join("place"));
        let talks = std::thread::spawn(move || {
            while io::Write::write_all(&mut server, b"more").is_ok() {
                std::thread::sleep(LOOK / 10);
            }
        });
        assert!(!gone(&mut *conn.stream, LOOK * 4));
        conn.end = End::Over;
        drop(conn);
        talks.join().unwrap();
    }
}

//! How a connection ends. The server counts one until its process has let go of it, which is a few
//! milliseconds after the client's goodbye, or tens of them on a busy machine. What pays for the
//! connection, a place of the broker or the room of a case, is given on only then, so every end
//! waits for the server: the end of its stream shows that it let go.
//!
//! An end that the server does not confirm in time stops waiting and gives nothing on: the place
//! stays with the connection, on a thread of its own, and comes back the moment the server lets go
//! or this process ends. A room is never given on with it: [`Conn::leave_room`] takes a place for
//! the connection first, and [`Conn::end`] fails.

use super::frame::message;
use super::{Conn, PgError, Stream};
use std::io;
use std::time::{Duration, Instant};

/// How long one end waits, in all.
const LIMIT: Duration = Duration::from_secs(10);
/// The same once the run stops.
const STOP_LIMIT: Duration = Duration::from_secs(1);
/// How often a waiting end looks at the time and at the run.
const LOOK: Duration = Duration::from_millis(50);

impl Conn {
    /// Ends the connection, and fails unless the server let go of it. For a connection that its
    /// copy's own limit counts, so whoever uses the copy next may need it.
    pub(crate) fn end(mut self) -> Result<(), PgError> {
        match self.let_go() {
            true => Ok(()),
            false => Err(PgError::Io("the server did not end a connection".into())),
        }
    }

    /// Ends a connection that the room of a case pays for, before the room is given on. One that
    /// the server has not let go of holds a place of the broker from here on.
    pub(crate) fn leave_room(mut self) -> Result<(), PgError> {
        match self.let_go() {
            true => Ok(()),
            false => self.take_place(),
        }
    }

    /// Whether the server let go of the connection, waited for once.
    fn let_go(&mut self) -> bool {
        let stopping = fastgate_exec::process::owned::stopping;
        *self.ended.get_or_insert_with(|| {
            let _ = self.stream.write_all(&message(b'X', &[]));
            gone(&mut *self.stream, || match stopping() {
                true => STOP_LIMIT,
                false => LIMIT,
            })
        })
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        // A panic waits for nothing.
        if std::thread::panicking() {
            if self.ended.is_none() {
                let _ = self.stream.write_all(&message(b'X', &[]));
            }
        } else if self.let_go() {
            return;
        }
        let Some(place) = self.place.take() else {
            return;
        };
        let mut stream = std::mem::replace(&mut self.stream, Box::new(io::empty()));
        // Without a thread the place comes back now, and the stream closes.
        let _ = std::thread::Builder::new()
            .name("database-connection-end".into())
            .spawn(move || {
                gone(&mut *stream, || Duration::MAX);
                drop(place);
            });
    }
}

/// Whether the server closed `stream` before `limit`, which may change meanwhile, had passed.
fn gone(stream: &mut dyn Stream, limit: impl Fn() -> Duration) -> bool {
    let _ = stream.wait_at_most(LOOK);
    let began = Instant::now();
    let mut rest = [0; 1024];
    loop {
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
        if began.elapsed() >= limit() {
            return false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lock::{Mode, acquire, try_acquire};
    use std::net::{TcpListener, TcpStream};
    use std::path::Path;

    /// A connection that holds the place at `path`, and the server's side of it.
    fn placed(path: &Path) -> (Conn, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a listener");
        let client = TcpStream::connect(listener.local_addr().unwrap()).expect("connects");
        let conn = Conn {
            stream: Box::new(client),
            place: Some(acquire(path, Mode::Exclusive).expect("the place")),
            place_at: None,
            ended: None,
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
        assert!(!gone(&mut *conn.stream, || LOOK));
        conn.ended = Some(false);
        let began = Instant::now();
        assert!(conn.end().is_err());
        assert!(began.elapsed() < LIMIT, "waited once");
        assert!(!free(&path));
        io::Write::write_all(&mut server, b"late").expect("sent");
        assert!(!free(&path));
        drop(server);
        comes_back(&path);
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
        assert!(!gone(&mut *conn.stream, || LOOK * 4));
        conn.ended = Some(true);
        drop(conn);
        talks.join().unwrap();
    }
}

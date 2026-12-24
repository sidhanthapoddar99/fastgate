//! The request to end this process, as an event that a wait can wake on. Whoever catches the request
//! marks it here: the handler of a signal through [`on_signal`], and any other code through [`ask`].
//!
//! Nobody takes it back. A question that can use up its whole time, such as one to a tool that hangs,
//! ends at the request and does not start after it.

#[cfg(not(unix))]
use elsewhere as os;
#[cfg(unix)]
pub(crate) use os::event;
#[cfg(unix)]
pub use os::on_signal;

/// Reads what a program prints for as long as nobody asks this process to end. Then it is an error of
/// the kind `ConnectionAborted`, because one of the kind `Interrupted` would be read again.
pub(crate) struct Until<R>(pub(crate) R);

/// Whether this process was asked to end.
pub fn asked() -> bool {
    os::asked()
}

/// Marks the request, where no signal carries it.
pub fn ask() {
    os::ask();
}

#[cfg(unix)]
mod os {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::fd::AsFd;
    use std::io::{self, Read, Write};
    use std::os::unix::net::UnixStream;
    use std::sync::OnceLock;

    /// The end that a wait polls and the end that a request writes to. Nobody reads the bytes, so the
    /// first one says for good that the request is there.
    fn ends() -> io::Result<&'static [UnixStream; 2]> {
        static ENDS: OnceLock<[UnixStream; 2]> = OnceLock::new();
        if let Some(ends) = ENDS.get() {
            return Ok(ends);
        }
        let (read, write) = crate::launch::locked(UnixStream::pair)?;
        write.set_nonblocking(true)?;
        Ok(ENDS.get_or_init(|| [read, write]))
    }

    /// What a signal's handler writes a byte to when the signal asks this process to end.
    pub fn on_signal() -> io::Result<UnixStream> {
        ends()?[1].try_clone()
    }

    /// Readable from the request on. `None` when the system has no room for it.
    pub(crate) fn event() -> Option<&'static UnixStream> {
        ends().ok().map(|[read, _]| read)
    }

    pub(super) fn asked() -> bool {
        let now = Timespec::default();
        event().is_some_and(|event| {
            let mut fds = [PollFd::new(event, PollFlags::IN)];
            matches!(poll(&mut fds, Some(&now)), Ok(1..))
        })
    }

    pub(super) fn ask() {
        if let Ok([_, write]) = ends() {
            let mut write: &UnixStream = write;
            // It fails only when it is full, and then the request is there.
            let _ = write.write(b"x");
        }
    }

    impl<R: Read + AsFd> Read for super::Until<R> {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            let mut fds = vec![PollFd::new(&self.0, PollFlags::IN)];
            fds.extend(event().map(|event| PollFd::new(event, PollFlags::IN)));
            rustix::io::retry_on_intr(|| poll(&mut fds, None))?;
            // What was printed before the request still counts.
            match fds[0].revents().is_empty() {
                true => Err(io::ErrorKind::ConnectionAborted.into()),
                false => self.0.read(bytes),
            }
        }
    }
}

/// No wait here takes a second handle, so each one looks at the mark again and again.
#[cfg(not(unix))]
mod elsewhere {
    use std::io::{self, Read};
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A read here waits for the program, also after the request.
    impl<R: Read> Read for super::Until<R> {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            self.0.read(bytes)
        }
    }

    static ASKED: AtomicBool = AtomicBool::new(false);

    pub(super) fn asked() -> bool {
        ASKED.load(Ordering::SeqCst)
    }

    pub(super) fn ask() {
        ASKED.store(true, Ordering::SeqCst);
    }
}

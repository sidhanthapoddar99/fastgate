//! One connection to a message bus that its caller drives alone: it writes a call and reads until
//! the reply is there. It needs no other thread, so a call also works on a machine that can start
//! none.

use super::CallError;
use crate::isolation::systemd::client::elapsed;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::sockopt::{Timeout, set_socket_timeout};
use rustix::net::{
    AddressFamily, RecvFlags, SendFlags, SocketAddrUnix, SocketFlags, SocketType, connect, recv,
    send, socket_with,
};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::time::{Duration, Instant};
use zbus::Message;
use zbus::message::{PrimaryHeader, Type};

const BUS: &str = "org.freedesktop.DBus";
/// The bytes every message starts with, which give its whole length.
const START: usize = 16;
/// Far more than the properties of one unit take.
const MAX_MESSAGE: usize = 4 * 1024 * 1024;

pub(super) struct Link {
    socket: OwnedFd,
    /// What the bus sent and no one has taken yet.
    received: Vec<u8>,
}

impl Link {
    /// Connects to the bus at `path` and greets it.
    pub(super) fn open(path: &Path, end: Instant) -> io::Result<Self> {
        let socket = connected(&SocketAddrUnix::new(path)?, end)?;
        let mut link = Self {
            socket,
            received: Vec::new(),
        };
        let mut greeting = String::from("\0AUTH EXTERNAL ");
        for digit in rustix::process::geteuid().as_raw().to_string().bytes() {
            let _ = write!(greeting, "{digit:02x}");
        }
        greeting.push_str("\r\nBEGIN\r\n");
        let hello = Message::method_call("/org/freedesktop/DBus", "Hello")
            .destination(BUS)
            .interface(BUS)
            .build(&())
            .map_err(io::Error::other)?;
        let mut first = greeting.into_bytes();
        first.extend_from_slice(hello.data());
        link.write(&mut first.as_slice(), end)?;
        let answer = link.line(end)?;
        if !answer.starts_with(b"OK ") {
            let answer = String::from_utf8_lossy(&answer).into_owned();
            return Err(io::Error::other(format!(
                "the bus did not accept this user: {}",
                answer.trim_end()
            )));
        }
        let replies = link.replies(&[hello], end)?;
        if replies
            .iter()
            .any(|reply| reply.message_type() == Type::Error)
        {
            return Err(io::Error::other("the bus refused the greeting"));
        }
        Ok(link)
    }

    /// Sends `requests` in one write and waits for the reply to each, which can be an error reply.
    /// After a failure the link must not be used again, because a reply can still come.
    pub(super) fn call(
        &mut self,
        requests: &[Message],
        end: Instant,
    ) -> Result<Vec<Message>, CallError> {
        let bytes: Vec<u8> = requests
            .iter()
            .flat_map(|request| request.data().iter().copied())
            .collect();
        let mut unsent = bytes.as_slice();
        if let Err(why) = self.write(&mut unsent, end) {
            // The other side acts on whole messages only, so a request cut short was never made.
            let first = requests.first().map_or(0, |request| request.data().len());
            return Err(match bytes.len() - unsent.len() < first {
                true => CallError::Unsent(why),
                false => CallError::Unanswered(why),
            });
        }
        self.replies(requests, end).map_err(CallError::Unanswered)
    }

    /// Makes every later send on this link fail, as one to a closed bus does.
    #[cfg(test)]
    pub(super) fn break_off(&self) {
        rustix::net::shutdown(&self.socket, rustix::net::Shutdown::Write).expect("shut down");
    }

    /// Sends `bytes`, and leaves in it what did not go out.
    fn write(&mut self, bytes: &mut &[u8], end: Instant) -> io::Result<()> {
        while !bytes.is_empty() {
            left(end)?;
            match send(&self.socket, bytes, SendFlags::NOSIGNAL) {
                Ok(sent) => *bytes = &bytes[sent..],
                Err(Errno::AGAIN) => self.wait(PollFlags::OUT, end)?,
                Err(Errno::INTR) => {}
                Err(why) => return Err(why.into()),
            }
        }
        Ok(())
    }

    /// The reply to each of `requests`, in their order. What else the bus sends, such as a signal,
    /// is dropped.
    fn replies(&mut self, requests: &[Message], end: Instant) -> io::Result<Vec<Message>> {
        let serials = requests.iter().map(|r| r.primary_header().serial_num());
        let mut waiting: BTreeMap<_, _> = serials.zip(0..).collect();
        let mut replies = Vec::with_capacity(requests.len());
        while !waiting.is_empty() {
            self.fill(START, end)?;
            let (_, length) =
                PrimaryHeader::parse_with_len(&self.received).map_err(io::Error::other)?;
            if length > MAX_MESSAGE {
                return Err(io::Error::other("a reply from the bus exceeded its limit"));
            }
            self.fill(length, end)?;
            let bytes = self.received.drain(..length).collect();
            let message = Message::from_parts(bytes, &mut Vec::new()).map_err(io::Error::other)?;
            let answers = matches!(message.message_type(), Type::MethodReturn | Type::Error);
            let request = (message.header().reply_serial())
                .filter(|_| answers)
                .and_then(|serial| waiting.remove(&serial));
            if let Some(request) = request {
                replies.push((request, message));
            }
        }
        replies.sort_by_key(|(request, _)| *request);
        Ok(replies.into_iter().map(|(_, reply)| reply).collect())
    }

    /// One line of the greeting, with its end.
    fn line(&mut self, end: Instant) -> io::Result<Vec<u8>> {
        loop {
            if let Some(at) = self.received.iter().position(|byte| *byte == b'\n') {
                return Ok(self.received.drain(..=at).collect());
            }
            if self.received.len() > MAX_MESSAGE {
                return Err(io::Error::other("the bus sent no end of its greeting"));
            }
            self.fill(self.received.len() + 1, end)?;
        }
    }

    /// Reads until `length` bytes wait to be taken.
    fn fill(&mut self, length: usize, end: Instant) -> io::Result<()> {
        let mut chunk = [0; 16 * 1024];
        while self.received.len() < length {
            left(end)?;
            match recv(&self.socket, &mut chunk, RecvFlags::empty()) {
                Ok((0, _)) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok((read, _)) => self.received.extend_from_slice(&chunk[..read]),
                Err(Errno::AGAIN) => self.wait(PollFlags::IN, end)?,
                Err(Errno::INTR) => {}
                Err(why) => return Err(why.into()),
            }
        }
        Ok(())
    }

    fn wait(&self, ready: PollFlags, end: Instant) -> io::Result<()> {
        let left = Timespec::try_from(left(end)?).map_err(io::Error::other)?;
        match poll(&mut [PollFd::new(&self.socket, ready)], Some(&left)) {
            Ok(_) | Err(Errno::INTR) => Ok(()),
            Err(why) => Err(why.into()),
        }
    }
}

/// A socket connected to `address`. The kernel itself waits while the listener's queue is full, and
/// a send timeout limits that wait. A socket that does not block would fail at once instead.
fn connected(address: &SocketAddrUnix, end: Instant) -> io::Result<OwnedFd> {
    let flags = SocketFlags::CLOEXEC;
    let socket = socket_with(AddressFamily::UNIX, SocketType::STREAM, flags, None)?;
    loop {
        set_socket_timeout(&socket, Timeout::Send, Some(left(end)?))?;
        match connect(&socket, address) {
            Ok(()) => break,
            Err(Errno::AGAIN | Errno::INTR) => {}
            Err(why) => return Err(why.into()),
        }
    }
    rustix::io::ioctl_fionbio(&socket, true)?;
    Ok(socket)
}

/// The time until `end`, or an error at or past it. Each read and write asks, because a busy
/// socket never waits.
fn left(end: Instant) -> io::Result<Duration> {
    let left = end.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(elapsed());
    }
    Ok(left)
}

#[cfg(test)]
mod tests;

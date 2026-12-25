//! A one-shot request on a link of its own. Connecting is the request: its entire scope is fixed by
//! the worker's sealed plan. The coordinator answers only the worker it started, which each link
//! proves by the worker's process number and birth.

mod files;
#[cfg(test)]
mod tests;

use super::Endpoint;
use crate::Link;
use std::{io, time::Duration};

/// The most an answer holds.
const ANSWER_LIMIT: u64 = 1 << 20;

/// The coordinator's end for the request of one worker.
pub struct Listener {
    inner: Waits,
}

enum Waits {
    #[cfg(target_os = "linux")]
    Socket(super::socket::Tail),
    Files(files::Waits),
}

/// What the worker waits for. One that is dropped unsent gives it an empty answer.
pub struct Reply {
    inner: Answer,
}

enum Answer {
    #[cfg(target_os = "linux")]
    Socket(std::os::unix::net::UnixStream),
    Files(files::Answer),
}

impl Listener {
    pub fn new(link: Link) -> io::Result<(Self, Endpoint)> {
        let (inner, endpoint) = match link {
            #[cfg(target_os = "linux")]
            Link::Native => {
                let (tail, endpoint) = super::socket::Tail::create()?;
                (Waits::Socket(tail), endpoint)
            }
            Link::Portable => {
                let (waits, endpoint) = files::Waits::create()?;
                (Waits::Files(waits), endpoint)
            }
        };
        Ok((Self { inner }, endpoint))
    }

    /// The request of the worker `pid` born at `birth`, once it made one.
    pub fn accept(&self, pid: u32, birth: u64) -> Option<Reply> {
        let inner = match &self.inner {
            #[cfg(target_os = "linux")]
            Waits::Socket(tail) => Answer::Socket(tail.verified((pid, birth))?),
            Waits::Files(waits) => Answer::Files(waits.verified((pid, birth))?),
        };
        Some(Reply { inner })
    }
}

impl Reply {
    pub fn send(self, bytes: &[u8]) -> io::Result<()> {
        match self.inner {
            #[cfg(target_os = "linux")]
            Answer::Socket(stream) => answer_on(stream, bytes),
            Answer::Files(answer) => answer.send(bytes),
        }
    }
}

#[cfg(target_os = "linux")]
fn answer_on(mut stream: std::os::unix::net::UnixStream, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    stream.set_write_timeout(Some(super::FLUSH_WAIT))?;
    stream.set_nonblocking(false)?;
    stream.write_all(bytes)?;
    stream.shutdown(std::net::Shutdown::Write)
}

/// Makes the request of this process at `endpoint`, and waits up to `timeout` for the answer.
pub fn receive(endpoint: &Endpoint, timeout: Duration) -> io::Result<Vec<u8>> {
    match endpoint {
        #[cfg(target_os = "linux")]
        Endpoint::Socket { name, coordinator } => ask_on(name, *coordinator, timeout),
        Endpoint::File { events } => files::receive(events, timeout),
    }
}

#[cfg(target_os = "linux")]
fn ask_on(name: &str, coordinator: u32, timeout: Duration) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let peer =
        super::socket::Sink::connect(name, coordinator).ok_or(io::ErrorKind::ConnectionRefused)?;
    peer.set_read_timeout(Some(timeout))?;
    peer.set_nonblocking(false)?;
    let mut bytes = Vec::new();
    peer.take(ANSWER_LIMIT).read_to_end(&mut bytes)?;
    Ok(bytes)
}

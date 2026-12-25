//! Live events from a worker to the coordinator that started it: one line apiece, observations
//! only. The worker's report and exact retirement stay the authority for anything that can change
//! a verdict, so a slow or lost line only delays what a view draws.
//!
//! The coordinator makes an [`EventTail`] per worker and passes its [`Endpoint`] in the worker's
//! arguments. The worker opens an [`EventSink`] on it. An empty line ends the stream, so a reader
//! can tell a worker that finished from one that has not written yet on every link.

pub mod request;
#[cfg(target_os = "linux")]
mod socket;
mod tail_file;

use super::Link;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::PathBuf;
use std::time::Duration;

/// The longest line one event may take, its newline not counted.
pub const LINE_LIMIT: usize = 16 * 1024;
/// The most a tail reads at one poll: about what a worker can keep back while its coordinator is
/// slow to read, so a worker that finishes with a backlog of case events hands it over in one poll
/// and not one part per poll of the coordinator's wait loop, and no more, so one busy worker cannot
/// hold that loop.
const READ_LIMIT: usize = 4 << 20;
/// How long a finishing worker waits for its coordinator to take an event that must arrive.
pub const FLUSH_WAIT: Duration = Duration::from_secs(2);

/// Where a worker sends its events. It travels in the worker's arguments as JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Endpoint {
    /// An abstract socket, and the coordinator that must be its peer.
    #[cfg(target_os = "linux")]
    Socket { name: String, coordinator: u32 },
    /// An append-only file in a folder only this account can enter. For a [`request`], the answer
    /// comes in a file beside it.
    File { events: PathBuf },
}

/// The coordinator's end for one worker.
pub struct EventTail {
    inner: Tail,
    endpoint: Endpoint,
    bytes: Vec<u8>,
    ended: bool,
}

enum Tail {
    #[cfg(target_os = "linux")]
    Socket(socket::Tail),
    File(tail_file::Tail),
}

/// What one poll of a tail found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Drained {
    /// Each whole line read since the last poll, without its newline.
    pub lines: Vec<Vec<u8>>,
    /// The stream is over: the worker closed it, a read failed, or a line was too long.
    pub ended: bool,
}

impl EventTail {
    pub fn create(link: Link) -> io::Result<EventTail> {
        let (inner, endpoint) = match link {
            #[cfg(target_os = "linux")]
            Link::Native => {
                let (tail, endpoint) = socket::Tail::create()?;
                (Tail::Socket(tail), endpoint)
            }
            Link::Portable => {
                let (tail, endpoint) = tail_file::Tail::create()?;
                (Tail::File(tail), endpoint)
            }
        };
        Ok(EventTail {
            inner,
            endpoint,
            bytes: Vec::new(),
            ended: false,
        })
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Reads what worker `(pid, birth)` wrote since the last poll. The native link takes a peer
    /// only once its kernel credentials name that worker; the portable link's folder admits only
    /// this account, and the file is the worker's alone.
    pub fn drain(&mut self, worker: (u32, u64)) -> Drained {
        if self.ended {
            return Drained {
                lines: Vec::new(),
                ended: true,
            };
        }
        let closed = match &mut self.inner {
            #[cfg(target_os = "linux")]
            Tail::Socket(tail) => tail.read(worker, &mut self.bytes, READ_LIMIT),
            Tail::File(tail) => {
                let _ = worker;
                tail.read(&mut self.bytes, READ_LIMIT)
            }
        };
        let (lines, finished) = split_lines(&mut self.bytes);
        self.ended = closed || finished;
        Drained {
            lines,
            ended: self.ended,
        }
    }
}

/// Takes each whole line from `bytes`. True as the second value once the stream is over: an empty
/// line ends it, and so does a line, or an unfinished tail, longer than [`LINE_LIMIT`].
/// The lines taken leave `bytes` in one move at the end, because moving the rest down after each
/// line costs the square of a large poll's size.
fn split_lines(bytes: &mut Vec<u8>) -> (Vec<Vec<u8>>, bool) {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut bad = false;
    while let Some(end) = bytes[start..].iter().position(|b| *b == b'\n') {
        if end > LINE_LIMIT || end == 0 {
            bad = true;
            break;
        }
        lines.push(bytes[start..start + end].to_vec());
        start += end + 1;
    }
    bytes.drain(..start);
    let overlong = bytes.len() > LINE_LIMIT;
    (lines, bad || overlong)
}

/// The worker's end. It never blocks the run: what the coordinator has not taken yet waits in a
/// bounded buffer.
pub struct EventSink {
    inner: Sink,
}

enum Sink {
    #[cfg(target_os = "linux")]
    Socket(socket::Sink),
    File(tail_file::Sink),
}

impl EventSink {
    /// Opens the sink on `endpoint`, or `None` when it cannot be reached or its peer is not the
    /// coordinator it names. The worker opens it after it verifies its lease. It is never
    /// installed as stdio or inherited by a workload.
    pub fn open(endpoint: &Endpoint) -> Option<EventSink> {
        let inner = match endpoint {
            #[cfg(target_os = "linux")]
            Endpoint::Socket { name, coordinator } => {
                Sink::Socket(socket::Sink::open(name, *coordinator)?)
            }
            Endpoint::File { events } => Sink::File(tail_file::Sink::open(events)?),
        };
        Some(EventSink { inner })
    }

    /// Sends `line` if it fits, or drops it: an event only draws progress. A line of
    /// [`LINE_LIMIT`] bytes or more is dropped, because the tail would end the stream on it.
    pub fn send(&mut self, line: &[u8]) {
        if line.is_empty() || line.len() >= LINE_LIMIT {
            return;
        }
        match &mut self.inner {
            #[cfg(target_os = "linux")]
            Sink::Socket(sink) => sink.send(line),
            Sink::File(sink) => sink.send(line),
        }
    }

    /// Sends `line` and waits up to [`FLUSH_WAIT`] until the link holds it: an event the run
    /// depends on, such as a case failure that fences later work.
    pub fn deliver(&mut self, line: &[u8]) -> io::Result<()> {
        match &mut self.inner {
            #[cfg(target_os = "linux")]
            Sink::Socket(sink) => sink.deliver(line),
            Sink::File(sink) => sink.deliver(line),
        }
    }
}

/// Writes `bytes`, whole lines, to `endpoint` as they are and ends the stream, as a broken or
/// foreign worker might. Tests use it to prove what a tail refuses.
#[cfg(any(test, feature = "test-link"))]
pub fn write_raw(endpoint: &Endpoint, bytes: &[u8]) -> io::Result<()> {
    match endpoint {
        #[cfg(target_os = "linux")]
        Endpoint::Socket { name, .. } => socket::write_raw(name, bytes),
        Endpoint::File { events } => tail_file::write_raw(events, bytes),
    }
}

#[cfg(test)]
mod tests;

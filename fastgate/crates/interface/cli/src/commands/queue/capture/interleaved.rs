//! Two output streams filtered as one. Each stream's pipe has a reader thread that hands its
//! chunks to one filter in the order they arrive; the filter finds credentials across both and in
//! each alone, and writes each clean byte to the sink of the stream it came from, flushing before
//! it switches sinks. A reader that sees both sinks together then sees them in the order filtered,
//! so a credential split across stdout and stderr never reaches it whole, and a reader of one sink
//! never sees one written to its stream in pieces around the other stream's bytes.

use super::{Capture, Drain, REDACTED, fd};
use fastgate_base::pipe::{self, Reader};
use std::io::{self, ErrorKind, Read, Write};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

/// How long a reader or the filter waits before it looks for a stop.
const WAIT: Duration = Duration::from_millis(100);

/// The stream a chunk came from, as an index into the sinks: stdout, then stderr.
type Stream = usize;
type Arrival = (Stream, io::Result<Vec<u8>>);
type Sink = Box<dyn Write + Send>;

/// Starts the filter over two new pipes, and returns it with the stdout and stderr a child gets.
pub(super) fn start(
    stdout: impl Write + Send + 'static,
    stderr: impl Write + Send + 'static,
    secrets: Vec<Vec<u8>>,
) -> io::Result<(Capture, Stdio, Stdio)> {
    let (out, out_writer) = pipe::pair()?;
    let (err, err_writer) = pipe::pair()?;
    let capture = filter_pipes([out, err], [Box::new(stdout), Box::new(stderr)], secrets)?;
    Ok((capture, fd(out_writer), fd(err_writer)))
}

/// Starts the filter over the read ends of the stdout and stderr pipes.
fn filter_pipes(
    [out, err]: [Reader; 2],
    sinks: [Sink; 2],
    secrets: Vec<Vec<u8>>,
) -> io::Result<Capture> {
    let stop = Arc::new(AtomicBool::new(false));
    let (send, arrived) = mpsc::channel();
    let pumped = pump(out, 0, send.clone(), &stop).and_then(|()| pump(err, 1, send, &stop));
    if let Err(error) = pumped {
        stop.store(true, Ordering::Relaxed);
        return Err(error);
    }
    let (done, signal) = mpsc::channel();
    let ended = Arc::clone(&stop);
    let worker = std::thread::Builder::new()
        .name("fastgate-output".into())
        .spawn(move || {
            let _readers = StopReaders(ended);
            filter(&arrived, sinks, &secrets, &signal)
        });
    match worker {
        Ok(worker) => Ok(Capture { done, worker }),
        Err(error) => {
            stop.store(true, Ordering::Relaxed);
            Err(error)
        }
    }
}

/// Ends both reader threads once the filter is gone, whatever ended it.
struct StopReaders(Arc<AtomicBool>);

impl Drop for StopReaders {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Reads one pipe on a thread of its own and sends each chunk, then an empty chunk at its end.
fn pump(
    mut input: Reader,
    from: Stream,
    send: Sender<Arrival>,
    stop: &Arc<AtomicBool>,
) -> io::Result<()> {
    input.set_read_timeout(WAIT)?;
    let stop = Arc::clone(stop);
    std::thread::Builder::new()
        .name("fastgate-output-pipe".into())
        .spawn(move || {
            let mut chunk = [0_u8; 8192];
            while !stop.load(Ordering::Relaxed) {
                let read = match input.read(&mut chunk) {
                    Ok(n) => Ok(chunk[..n].to_vec()),
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                        ) =>
                    {
                        continue;
                    }
                    Err(e) => Err(e),
                };
                let last = !matches!(&read, Ok(bytes) if !bytes.is_empty());
                if send.send((from, read)).is_err() || last {
                    return;
                }
            }
        })?;
    Ok(())
}

/// The views a credential is looked for in: both streams in the order their bytes arrived, then
/// stdout alone, then stderr alone. A credential split across the streams shows whole only in the
/// first; one written to a single stream in pieces with the other stream's bytes between them
/// shows whole only in its own stream's view.
const VIEWS: usize = 3;

/// Bytes not yet written, in the order they arrived, each with the stream it came from and
/// whether a credential found already hides it.
#[derive(Default)]
struct Pending {
    bytes: Vec<u8>,
    from: Vec<Stream>,
    hidden: Vec<bool>,
    /// For each view, how many of its leading pending bytes still belong to a credential it
    /// matched, so its next search resumes where that credential ended.
    inside: [usize; VIEWS],
}

impl Pending {
    fn push(&mut self, from: Stream, bytes: &[u8]) {
        let len = self.bytes.len() + bytes.len();
        self.from.resize(len, from);
        self.hidden.resize(len, false);
        self.bytes.extend_from_slice(bytes);
    }

    /// The indices of the bytes `view` sees, in order.
    fn view(&self, view: usize) -> Vec<usize> {
        (0..self.bytes.len())
            .filter(|&at| view == 0 || self.from[at] == view - 1)
            .collect()
    }

    fn drain(&mut self, to: usize) {
        self.bytes.drain(..to);
        self.from.drain(..to);
        self.hidden.drain(..to);
    }
}

fn filter(
    arrived: &Receiver<Arrival>,
    mut sinks: [Sink; 2],
    secrets: &[Vec<u8>],
    done: &Receiver<()>,
) -> io::Result<()> {
    let mut pending = Pending::default();
    let mut open = [true, true];
    let mut drain = Drain::Running;
    while open.contains(&true) {
        if let Err(stuck) = drain.check(done) {
            // A stream that never closed ends the filter, the way its end would have: what is
            // held back for it is written, so the stream that did close reaches its sink whole.
            write_tagged(&mut sinks, &mut pending, secrets, [false, false])?;
            return Err(stuck);
        }
        match arrived.recv_timeout(WAIT) {
            Ok((from, Ok(bytes))) if bytes.is_empty() => open[from] = false,
            Ok((from, Ok(bytes))) => pending.push(from, &bytes),
            Ok((_, Err(error))) => return Err(error),
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other("an output reader stopped unexpectedly"));
            }
        }
        write_tagged(&mut sinks, &mut pending, secrets, open)?;
    }
    write_tagged(&mut sinks, &mut pending, secrets, open)
}

/// Writes every byte of `pending` that no later byte can make part of a credential, in arrival
/// order, each run to its own stream's sink and flushed before the next run starts. A byte any
/// view finds in a credential is hidden; the credential's mark goes to the stream its first byte
/// came from. A stream still `open` may yet extend a credential its view or the merged view ends
/// with, so the bytes from that credential's start on wait.
fn write_tagged(
    sinks: &mut [Sink; 2],
    pending: &mut Pending,
    secrets: &[Vec<u8>],
    open: [bool; 2],
) -> io::Result<()> {
    let views = pending.views(open);
    let ready = views
        .iter()
        .filter_map(|view| {
            let held = match view.growing {
                true => held_from(&view.seen, secrets),
                false => view.seen.len(),
            };
            view.at.get(held).copied()
        })
        .min()
        .unwrap_or(pending.bytes.len());
    let found = pending.credentials(&views, secrets, ready);
    for (stream, run) in pending.runs(found, ready) {
        let sink = &mut sinks[stream];
        sink.write_all(&run)?;
        sink.flush()?;
    }
    pending.drain(ready);
    Ok(())
}

/// The bytes one view sees, and whether its stream may still grow.
struct View {
    at: Vec<usize>,
    seen: Vec<u8>,
    growing: bool,
}

impl Pending {
    fn views(&self, open: [bool; 2]) -> Vec<View> {
        (0..VIEWS)
            .map(|view| {
                let at = self.view(view);
                let seen = at.iter().map(|&index| self.bytes[index]).collect();
                let growing = match view {
                    0 => open.contains(&true),
                    stream => open[stream - 1],
                };
                View { at, seen, growing }
            })
            .collect()
    }

    /// Every credential each view finds starting before `ready`, as the indices of its bytes,
    /// sorted by where it starts. Each view searches left to right, a match taking its bytes from
    /// the search, as the single-stream filter does.
    fn credentials(
        &mut self,
        views: &[View],
        secrets: &[Vec<u8>],
        ready: usize,
    ) -> Vec<Vec<usize>> {
        let mut found: Vec<Vec<usize>> = Vec::new();
        for (index, view) in views.iter().enumerate() {
            let mut next = self.inside[index];
            while next < view.seen.len() && view.at[next] < ready {
                let seen = &view.seen[next..];
                match secrets.iter().find(|secret| seen.starts_with(secret)) {
                    Some(secret) => {
                        found.push(view.at[next..next + secret.len()].to_vec());
                        next += secret.len();
                    }
                    None => next += 1,
                }
            }
            let written = view.at.partition_point(|&at| at < ready);
            self.inside[index] = next.saturating_sub(written);
        }
        found.sort_by_key(|credential| credential[0]);
        found
    }

    /// The clean bytes before `ready`, in arrival order, as runs of one stream each. Hides every
    /// byte of each credential in `found`, and puts one mark where a credential starts on a byte
    /// no earlier credential hid.
    fn runs(&mut self, found: Vec<Vec<usize>>, ready: usize) -> Vec<(Stream, Vec<u8>)> {
        let mut runs: Vec<(Stream, Vec<u8>)> = Vec::new();
        let mut credentials = found.iter().peekable();
        for index in 0..ready {
            let was_hidden = self.hidden[index];
            let mut starts = false;
            while let Some(credential) = credentials.next_if(|credential| credential[0] == index) {
                starts = true;
                for &byte in credential {
                    self.hidden[byte] = true;
                }
            }
            let piece = match (starts && !was_hidden, self.hidden[index]) {
                (true, _) => REDACTED,
                (false, true) => continue,
                (false, false) => &self.bytes[index..=index],
            };
            match runs.last_mut() {
                Some((last, run)) if *last == self.from[index] => run.extend_from_slice(piece),
                _ => runs.push((self.from[index], piece.to_vec())),
            }
        }
        runs
    }
}

/// Where the bytes start that more bytes could still turn into a credential: the first position
/// from which the rest of `seen` begins some credential without completing it, or its end.
fn held_from(seen: &[u8], secrets: &[Vec<u8>]) -> usize {
    let longest = secrets.iter().map(Vec::len).max().unwrap_or(0);
    (seen.len().saturating_sub(longest.saturating_sub(1))..seen.len())
        .find(|&at| {
            let tail = &seen[at..];
            secrets
                .iter()
                .any(|secret| secret.len() > tail.len() && secret.starts_with(tail))
        })
        .unwrap_or(seen.len())
}

#[cfg(test)]
#[path = "interleaved/tests.rs"]
mod tests;

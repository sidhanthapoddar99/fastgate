//! Two output streams filtered as one. Each stream's pipe has a reader thread that hands its
//! chunks to one filter in the order they arrive; the filter finds credentials across both and in
//! each alone, and writes each clean byte to the sink of the stream it came from, flushing before
//! it switches sinks. A reader that sees both sinks together then sees them in the order filtered,
//! so a credential split across stdout and stderr never reaches it whole, and a reader of one sink
//! never sees one written to its stream in pieces around the other stream's bytes.

use super::{Capture, Drain, fd};
use fastgate_base::pipe::{self, Reader};
use fastgate_base::secret::{Fate, MASK, Masker};
use std::collections::VecDeque;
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
            filter(&arrived, sinks, Pending::new(&secrets), &signal)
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

/// The bytes not yet written, and the views a credential is looked for in. One split across the
/// streams shows whole only in both together, in the order their bytes arrived; one written to a
/// single stream in pieces with the other stream's bytes between them shows whole only in that
/// stream alone.
struct Pending {
    together: Masker,
    alone: [Masker; 2],
    /// The stream each byte came from, in the order they arrived.
    from: VecDeque<Stream>,
    /// What each view has decided of those bytes.
    in_both: VecDeque<(u8, Fate)>,
    in_own: [VecDeque<(u8, Fate)>; 2],
}

impl Pending {
    fn new(secrets: &[Vec<u8>]) -> Self {
        let masker = || Masker::new(secrets.iter().cloned(), MASK);
        Self {
            together: masker(),
            alone: [masker(), masker()],
            from: VecDeque::new(),
            in_both: VecDeque::new(),
            in_own: Default::default(),
        }
    }

    fn push(&mut self, from: Stream, bytes: &[u8]) {
        self.from.extend(std::iter::repeat_n(from, bytes.len()));
        self.in_both.extend(self.together.decide(bytes));
        self.in_own[from].extend(self.alone[from].decide(bytes));
    }

    /// The stream has ended, so no later byte of it completes a credential.
    fn end(&mut self, from: Stream) {
        self.in_own[from].extend(self.alone[from].rest());
    }

    /// Writes every byte that both its views have decided, in arrival order, each run to its own
    /// stream's sink and flushed before the next run starts. A byte that either view finds in a
    /// credential is hidden; the credential's mark goes to the stream its first byte came from.
    fn write(&mut self, sinks: &mut [Sink; 2]) -> io::Result<()> {
        let mut runs: Vec<(Stream, Vec<(u8, Fate)>)> = Vec::new();
        while let Some(&from) = self.from.front()
            && let Some(&(byte, in_both)) = self.in_both.front()
            && let Some(&(_, in_own)) = self.in_own[from].front()
        {
            self.from.pop_front();
            self.in_both.pop_front();
            self.in_own[from].pop_front();
            let decided = (byte, in_both.max(in_own));
            match runs.last_mut() {
                _ if decided.1 == Fate::Hidden => {}
                Some((last, run)) if *last == from => run.push(decided),
                _ => runs.push((from, vec![decided])),
            }
        }
        for (stream, run) in runs {
            let sink = &mut sinks[stream];
            self.together.write(&run, sink)?;
            sink.flush()?;
        }
        Ok(())
    }

    /// Writes all that is left, because no more bytes come.
    fn finish(&mut self, sinks: &mut [Sink; 2]) -> io::Result<()> {
        self.end(0);
        self.end(1);
        self.in_both.extend(self.together.rest());
        self.write(sinks)
    }
}

fn filter(
    arrived: &Receiver<Arrival>,
    mut sinks: [Sink; 2],
    mut pending: Pending,
    done: &Receiver<()>,
) -> io::Result<()> {
    let mut open = [true, true];
    let mut drain = Drain::Running;
    while open.contains(&true) {
        if let Err(stuck) = drain.check(done) {
            // A stream that never closed ends the filter, the way its end would have: what is
            // held back for it is written, so the stream that did close reaches its sink whole.
            pending.finish(&mut sinks)?;
            return Err(stuck);
        }
        match arrived.recv_timeout(WAIT) {
            Ok((from, Ok(bytes))) if bytes.is_empty() => {
                open[from] = false;
                pending.end(from);
            }
            Ok((from, Ok(bytes))) => pending.push(from, &bytes),
            Ok((_, Err(error))) => return Err(error),
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other("an output reader stopped unexpectedly"));
            }
        }
        pending.write(&mut sinks)?;
    }
    pending.finish(&mut sinks)
}

#[cfg(test)]
#[path = "interleaved/tests.rs"]
mod tests;

//! The test's stdout and stderr on their way to the wrapper's caller, with the copy's password
//! replaced by the mask. The wrapper opens the copy itself, so its caller never learns the
//! password and cannot hide it in what it shows.

use fastgate_base::secret::{MASK, Masker};
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// How long output may still come after the test ended while one of its descendants lives on. The
/// session retires such a descendant, and output it writes later is not passed on.
const STRAGGLER_WAIT: Duration = Duration::from_millis(200);

/// The threads that pass the test's output on, one for each pipe.
pub(super) struct Passing {
    ended: Receiver<()>,
    pipes: usize,
}

impl Passing {
    /// Gives the test pipes in place of the wrapper's own stdout and stderr, and passes what comes
    /// through them on, masked. One pipe serves both when they are one file, so their order holds.
    pub(super) fn start(cmd: &mut Command, secret: &str) -> io::Result<Self> {
        let out = io::stdout().as_fd().try_clone_to_owned()?;
        let err = io::stderr().as_fd().try_clone_to_owned()?;
        let one_file = same_file(&out, &err);
        let (ended_tx, ended) = channel();
        let (read, write) = io::pipe()?;
        pass_on(read, out, secret, ended_tx.clone());
        if one_file {
            cmd.stdout(Stdio::from(write.try_clone()?)).stderr(write);
            return Ok(Self { ended, pipes: 1 });
        }
        cmd.stdout(write);
        let (read, write) = io::pipe()?;
        pass_on(read, err, secret, ended_tx);
        cmd.stderr(write);
        Ok(Self { ended, pipes: 2 })
    }

    /// Waits until all output is passed on: until each pipe closes, or, when `stragglers` holds,
    /// a short while longer only.
    pub(super) fn finish(self, stragglers: bool) {
        let until = Instant::now() + STRAGGLER_WAIT;
        for _ in 0..self.pipes {
            let ended = match stragglers {
                false => self.ended.recv().map_err(drop),
                true => (self.ended)
                    .recv_timeout(until.saturating_duration_since(Instant::now()))
                    .map_err(drop),
            };
            if ended.is_err() {
                return;
            }
        }
    }
}

fn same_file(a: &OwnedFd, b: &OwnedFd) -> bool {
    match (rustix::fs::fstat(a), rustix::fs::fstat(b)) {
        (Ok(a), Ok(b)) => (a.st_dev, a.st_ino) == (b.st_dev, b.st_ino),
        _ => false,
    }
}

/// Copies `pipe` to `to`, masked, on a thread of its own. A caller that stops reading stops the
/// copy, so the test sees its pipe closed as it would have seen the caller's.
fn pass_on(pipe: io::PipeReader, to: OwnedFd, secret: &str, ended: Sender<()>) {
    let masker = Masker::new([secret], MASK);
    std::thread::spawn(move || {
        let _copied = masker.copy(pipe, std::fs::File::from(to));
        let _ = ended.send(());
    });
}

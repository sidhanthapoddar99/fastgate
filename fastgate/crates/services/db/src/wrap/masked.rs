//! The test's stdout and stderr on their way to the wrapper's caller, with the copy's password
//! replaced by the mask. The wrapper opens the copy itself, so its caller never learns the
//! password and cannot hide it in what it shows.

use fastgate_base::secret::MASK;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// How long output may still come after the test ended while one of its descendants lives on. The
/// session retires such a descendant, and output it writes later is not passed on.
const STRAGGLER_WAIT: Duration = Duration::from_millis(200);

/// Writes text with every occurrence of one secret masked, holding back only a tail that could
/// begin it, so a secret split over two writes is masked too.
pub(super) struct Masker {
    secret: Vec<u8>,
    held: Vec<u8>,
}

impl Masker {
    pub(super) fn new(secret: &str) -> Self {
        Self {
            secret: secret.as_bytes().to_vec(),
            held: Vec::new(),
        }
    }

    /// Writes `chunk` to `out`, masked, except a tail that could begin the secret.
    pub(super) fn push(&mut self, chunk: &[u8], out: &mut impl Write) -> io::Result<()> {
        self.held.extend_from_slice(chunk);
        if self.secret.is_empty() {
            return self.finish(out);
        }
        while let Some(at) = find(&self.held, &self.secret) {
            out.write_all(&self.held[..at])?;
            out.write_all(MASK.as_bytes())?;
            self.held.drain(..at + self.secret.len());
        }
        let keep = (1..self.secret.len().min(self.held.len() + 1))
            .rev()
            .find(|&len| self.held.ends_with(&self.secret[..len]))
            .unwrap_or(0);
        let ready = self.held.len() - keep;
        out.write_all(&self.held[..ready])?;
        self.held.drain(..ready);
        Ok(())
    }

    /// Writes what is held: the text has ended, so it cannot be the start of the secret.
    pub(super) fn finish(&mut self, out: &mut impl Write) -> io::Result<()> {
        out.write_all(&self.held)?;
        self.held.clear();
        Ok(())
    }
}

fn find(text: &[u8], secret: &[u8]) -> Option<usize> {
    let first = secret[0];
    (0..=text.len().checked_sub(secret.len())?)
        .find(|&at| text[at] == first && text[at..].starts_with(secret))
}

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
    let mut masker = Masker::new(secret);
    std::thread::spawn(move || {
        let (mut pipe, mut to) = (pipe, std::fs::File::from(to));
        let mut chunk = vec![0; 64 * 1024];
        let _copied = (|| -> io::Result<()> {
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) => return masker.finish(&mut to),
                    Ok(n) => masker.push(&chunk[..n], &mut to)?,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
            }
        })();
        drop(pipe);
        let _ = ended.send(());
    });
}

#[cfg(test)]
mod tests {
    use super::Masker;

    fn masked(secret: &str, chunks: &[&str]) -> String {
        let mut masker = Masker::new(secret);
        let mut out = Vec::new();
        for chunk in chunks {
            masker.push(chunk.as_bytes(), &mut out).unwrap();
        }
        masker.finish(&mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_secret_is_masked_wherever_the_writes_split_it() {
        let text = "pw c0ffee in url://u:c0ffee@h and c0ffeec0ffee c0ff end";
        let want = "pw [redacted] in url://u:[redacted]@h and [redacted][redacted] c0ff end";
        for cut in 0..=text.len() {
            let (a, b) = text.split_at(cut);
            assert_eq!(masked("c0ffee", &[a, b]), want, "cut at {cut}");
        }
        let bytes: Vec<String> = text.chars().map(String::from).collect();
        let bytes: Vec<&str> = bytes.iter().map(String::as_str).collect();
        assert_eq!(masked("c0ffee", &bytes), want);
        assert_eq!(masked("", &[text]), text);
    }

    #[test]
    fn only_a_tail_that_could_begin_the_secret_waits() {
        let mut masker = Masker::new("c0ffee");
        let mut out = Vec::new();
        masker.push(b"line one\nc0f", &mut out).unwrap();
        assert_eq!(out, b"line one\n");
        masker.push(b"x\n", &mut out).unwrap();
        assert_eq!(out, b"line one\nc0fx\n");
    }
}

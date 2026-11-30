use super::{ByteBudget, drain};
use crate::deadline::MonotonicDeadline;
use rustix::fd::OwnedFd;
use std::io;
use std::sync::mpsc;

/// Capture a payload supervised elsewhere. Both output streams can share the
/// returned pipe. Excess output is discarded after the same byte limit as tool capture.
pub struct OutputPipe(mpsc::Receiver<Result<Vec<u8>, String>>);

impl OutputPipe {
    pub fn open(limit: usize) -> io::Result<(Self, OwnedFd)> {
        let (reader, writer) = nix::unistd::pipe2(nix::fcntl::OFlag::O_CLOEXEC)?;
        let (send, receive) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("protected payload output".into())
            .spawn(move || {
                let mut reader = std::fs::File::from(reader);
                let output = drain::read_bytes(&mut reader, &ByteBudget::new(limit));
                if output.is_err() {
                    let _ = io::copy(&mut reader, &mut io::sink());
                }
                let _ = send.send(output);
            })?;
        Ok((Self(receive), writer))
    }

    pub fn finish(self, until: MonotonicDeadline) -> Result<Vec<u8>, String> {
        self.0
            .recv_timeout(until.remaining())
            .map_err(|_| "the payload output could not finish before the deadline".to_owned())?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, time::Duration};

    #[test]
    fn a_bounded_payload_pipe_drains_after_overflow() {
        let (capture, writer) = OutputPipe::open(8).unwrap();
        std::fs::File::from(writer)
            .write_all(&vec![b'x'; 64 * 1024])
            .unwrap();
        let deadline = MonotonicDeadline::after(Duration::from_secs(5)).unwrap();
        assert_eq!(
            capture.finish(deadline).unwrap_err(),
            "tool output exceeded the combined byte limit"
        );
    }
}

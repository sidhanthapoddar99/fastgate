use super::{ByteBudget, drain};
use fastgate_base::deadline::MonotonicDeadline;
use rustix::fd::OwnedFd;
use std::io;
use std::sync::mpsc;

/// Two distinct pipes charged against one capture allowance.
pub struct OutputPipes([OutputPipe; 2]);

impl OutputPipes {
    pub fn open(limit: usize) -> io::Result<(Self, [OwnedFd; 2])> {
        let budget = ByteBudget::new(limit);
        let (out, stdout) = OutputPipe::open(budget.clone())?;
        let (err, stderr) = OutputPipe::open(budget)?;
        Ok((Self([out, err]), [stdout, stderr]))
    }

    pub fn finish(self, until: MonotonicDeadline) -> Result<Vec<u8>, String> {
        let [out, err] = self.0;
        let mut out = out.finish(until)?;
        let err = err.finish(until)?;
        if !out.is_empty() && !err.is_empty() && out.last() != Some(&b'\n') {
            out.push(b'\n');
        }
        out.extend(err);
        Ok(out)
    }
}

struct OutputPipe(mpsc::Receiver<Result<Vec<u8>, String>>);

impl OutputPipe {
    fn open(budget: ByteBudget) -> io::Result<(Self, OwnedFd)> {
        let (reader, writer) = nix::unistd::pipe2(nix::fcntl::OFlag::O_CLOEXEC)?;
        let (send, receive) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("protected payload output".into())
            .spawn(move || {
                let mut reader = std::fs::File::from(reader);
                let output = drain::read_bytes(&mut reader, &budget);
                if output.is_err() {
                    let _ = io::copy(&mut reader, &mut io::sink());
                }
                let _ = send.send(output);
            })?;
        Ok((Self(receive), writer))
    }

    fn finish(self, until: MonotonicDeadline) -> Result<Vec<u8>, String> {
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
        let (capture, [writer, other]) = OutputPipes::open(8).unwrap();
        drop(other);
        std::fs::File::from(writer)
            .write_all(&vec![b'x'; 64 * 1024])
            .unwrap();
        let deadline = MonotonicDeadline::after(Duration::from_secs(5)).unwrap();
        assert_eq!(
            capture.finish(deadline).unwrap_err(),
            "tool output exceeded the combined byte limit"
        );
    }

    #[test]
    fn two_separate_streams_share_the_same_budget() {
        let (capture, [out, err]) = OutputPipes::open(8).unwrap();
        std::fs::File::from(out).write_all(b"12345").unwrap();
        std::fs::File::from(err).write_all(b"67890").unwrap();
        let deadline = MonotonicDeadline::after(Duration::from_secs(5)).unwrap();
        assert!(
            capture
                .finish(deadline)
                .unwrap_err()
                .contains("combined byte limit")
        );
    }
}

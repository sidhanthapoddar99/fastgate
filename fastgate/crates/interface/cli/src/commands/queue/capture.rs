//! Stream captured output through a filter before any of its bytes reach the retained file.
#[path = "capture/credentials.rs"]
pub(in crate::commands) mod credentials;
#[path = "capture/interleaved.rs"]
mod interleaved;

use credentials::secrets;
use fastgate_base::pipe::{self, Reader, Writer};
use fastgate_base::secret::{MASK, Masker};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::process::Stdio;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

pub(super) const INHERITED: &str = "_FASTGATE_REDACT_OUTPUT";

pub(in crate::commands) struct Capture {
    done: Sender<()>,
    worker: std::thread::JoinHandle<io::Result<()>>,
}

impl Capture {
    pub(in crate::commands) fn start(
        log: File,
        argv: &[OsString],
        duplicate: impl FnOnce(&Writer) -> io::Result<Writer>,
    ) -> io::Result<(Self, Stdio, Stdio)> {
        let (reader, writer) = pipe::pair()?;
        let copy = duplicate(&writer)?;
        let capture = Self::reader(
            reader,
            fastgate_store::logs::TextLog::new(log),
            secrets(argv),
        )?;
        Ok((capture, fd(writer), fd(copy)))
    }

    pub(super) fn forward(argv: &[OsString]) -> io::Result<(Vec<Self>, Stdio, Stdio)> {
        let values = secrets(argv);
        // A capture socket or pipeline can receive both descriptors. Filter their original
        // byte order together so a credential can span writes to stdout and stderr.
        if pipe::stdout_shares_stderr()? {
            let (reader, writer) = pipe::pair()?;
            let copy = writer.try_clone()?;
            let capture = Self::reader(reader, io::stdout(), values)?;
            return Ok((vec![capture], fd(writer), fd(copy)));
        }
        // Not every platform can tell whether the two descriptors reach one reader, and one
        // reader can still be further on. Filter both streams together, in the order their bytes
        // arrived, and each one alone, so no credential split across them or written to one in
        // pieces reaches either sink whole.
        let (capture, out, err) = interleaved::start(io::stdout(), io::stderr(), values)?;
        Ok((vec![capture], out, err))
    }

    fn reader(
        mut input: Reader,
        sink: impl Write + Send + 'static,
        secrets: Vec<Vec<u8>>,
    ) -> io::Result<Self> {
        input.set_read_timeout(Duration::from_millis(100))?;
        let (done, signal) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("fastgate-output".into())
            .spawn(move || filter(input, sink, Masker::new(secrets, MASK), signal))?;
        Ok(Self { done, worker })
    }
}

/// Tell every filter to drain before joining any of them.
pub(in crate::commands) fn finish_all(captures: Vec<Capture>) -> Vec<io::Error> {
    for capture in &captures {
        let _ = capture.done.send(());
    }
    captures
        .into_iter()
        .filter_map(|capture| {
            capture
                .worker
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("the output filter stopped unexpectedly")))
                .err()
        })
        .collect()
}

fn fd(writer: Writer) -> Stdio {
    Stdio::from(writer)
}

enum Drain {
    Running,
    WaitingForEof(Instant),
}

impl Drain {
    fn check(&mut self, done: &Receiver<()>) -> io::Result<()> {
        if matches!(self, Self::Running)
            && matches!(done.try_recv(), Ok(()) | Err(TryRecvError::Disconnected))
        {
            *self = Self::WaitingForEof(Instant::now() + Duration::from_secs(1));
        }
        if matches!(self, Self::WaitingForEof(end) if Instant::now() >= *end) {
            return Err(io::Error::new(
                ErrorKind::TimedOut,
                "the captured output did not close",
            ));
        }
        Ok(())
    }
}

fn filter(
    mut input: impl Read,
    mut output: impl Write,
    mut masker: Masker,
    done: Receiver<()>,
) -> io::Result<()> {
    let mut chunk = [0_u8; 8192];
    let mut drain = Drain::Running;
    loop {
        drain.check(&done)?;
        match input.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                masker.push(&chunk[..n], &mut output)?;
                output.flush()?;
            }
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    masker.finish(&mut output)?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finishing_filters_collects_every_diagnostic_even_after_a_failure() {
        let capture = |message| {
            let (done, signal) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                signal.recv().expect("receive drain request");
                Err(io::Error::other(message))
            });
            Capture { done, worker }
        };
        let faults = finish_all(vec![capture("first filter"), capture("second filter")]);
        let messages: Vec<_> = faults.iter().map(ToString::to_string).collect();
        assert_eq!(messages, ["first filter", "second filter"]);
    }

    /// What the filter writes of these two reads.
    fn filtered(first: &[u8], rest: &[u8], secrets: Vec<Vec<u8>>) -> String {
        let (_done, signal) = mpsc::channel();
        let mut log = Vec::new();
        let masker = Masker::new(secrets, MASK);
        filter(first.chain(rest), &mut log, masker, signal).expect("filter");
        String::from_utf8(log).expect("text")
    }

    /// Stdout keeps a line until its line break, so a question would wait for the command's end.
    #[test]
    fn a_line_without_a_line_break_shows_before_the_next_read() {
        #[derive(Clone, Default)]
        struct Screen(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl Write for Screen {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().write(bytes)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        /// What asks once and then waits for its answer.
        struct Asks(Screen, bool);
        impl Read for Asks {
            fn read(&mut self, chunk: &mut [u8]) -> io::Result<usize> {
                if std::mem::replace(&mut self.1, true) {
                    assert_eq!(*self.0.0.lock().unwrap(), b"go on? ");
                    return Ok(0);
                }
                (&b"go on? "[..]).read(chunk)
            }
        }
        let screen = Screen::default();
        let stdout = io::LineWriter::new(screen.clone());
        let (_done, signal) = mpsc::channel();
        let masker = Masker::new(Vec::<Vec<u8>>::new(), MASK);
        filter(Asks(screen, false), stdout, masker, signal).expect("filter");
    }

    #[test]
    fn an_authorization_header_with_an_assignment_masks_the_bare_token() {
        let argv = [
            "tool".into(),
            "Authorization: Token token=synthetic-opaque".into(),
        ];
        let log = filtered(b"token alone: synthetic-opaque", b"", secrets(&argv));
        assert_eq!(log, "token alone: [redacted]");
    }

    /// Of two secrets that overlap, both are hidden in full, wherever a read ends.
    #[test]
    fn overlapping_secrets_leave_no_part_of_either_in_the_log() {
        let values = [&b"abcdef"[..], b"defghi", b"cde"].map(<[u8]>::to_vec);
        let text = b"key abcdefghi and defghi, abcdefabcdef end abcdef";
        let want = "key [redacted] and [redacted], [redacted][redacted] end [redacted]";
        for cut in 0..=text.len() {
            let (first, rest) = text.split_at(cut);
            let log = filtered(first, rest, values.to_vec());
            assert_eq!(log, want, "cut at {cut}");
        }
    }
}

//! Stream captured output through a filter before any of its bytes reach the retained file.
#[path = "capture/credentials.rs"]
mod credentials;

use credentials::secrets;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Seek, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::process::Stdio;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

pub(super) const INHERITED: &str = "_FASTGATE_REDACT_OUTPUT";

const REDACTED: &[u8] = b"[redacted]";

pub(in crate::commands) struct Capture {
    done: Sender<()>,
    worker: std::thread::JoinHandle<io::Result<()>>,
}

/// Attempt output held until the caller knows which execution supplies the verdict.
pub(super) struct Buffered {
    out: File,
    err: Option<File>,
}

impl Buffered {
    pub(super) fn new(dir: &std::path::Path) -> io::Result<Self> {
        let out = tempfile::tempfile_in(dir)?;
        let err = if same_capture_sink(io::stdout(), io::stderr())? {
            None
        } else {
            Some(tempfile::tempfile_in(dir)?)
        };
        Ok(Self { out, err })
    }

    pub(super) fn capture(&self, argv: &[OsString]) -> io::Result<(Vec<Capture>, Stdio, Stdio)> {
        let values = secrets(argv);
        if let Some(err) = &self.err {
            return Capture::split(self.out.try_clone()?, err.try_clone()?, values);
        }
        let (reader, writer) = UnixStream::pair()?;
        let copy = writer.try_clone()?;
        let capture = Capture::reader(reader, self.out.try_clone()?, values)?;
        Ok((vec![capture], fd(writer), fd(copy)))
    }

    pub(super) fn relay(mut self) -> io::Result<()> {
        self.out.rewind()?;
        io::copy(&mut self.out, &mut io::stdout().lock())?;
        if let Some(mut err) = self.err {
            err.rewind()?;
            io::copy(&mut err, &mut io::stderr().lock())?;
        }
        Ok(())
    }
}

impl Capture {
    pub(in crate::commands) fn start(
        log: File,
        argv: &[OsString],
        duplicate: impl FnOnce(&UnixStream) -> io::Result<UnixStream>,
    ) -> io::Result<(Self, Stdio, Stdio)> {
        let (reader, writer) = UnixStream::pair()?;
        let copy = duplicate(&writer)?;
        let capture = Self::reader(reader, log, secrets(argv))?;
        Ok((capture, fd(writer), fd(copy)))
    }

    pub(super) fn forward(argv: &[OsString]) -> io::Result<(Vec<Self>, Stdio, Stdio)> {
        let values = secrets(argv);
        // A capture socket or pipeline can receive both descriptors. Filter their original
        // byte order together so a credential can span writes to stdout and stderr.
        if same_capture_sink(io::stdout(), io::stderr())? {
            let (reader, writer) = UnixStream::pair()?;
            let copy = writer.try_clone()?;
            let capture = Self::reader(reader, io::stdout(), values)?;
            return Ok((vec![capture], fd(writer), fd(copy)));
        }
        Self::split(io::stdout(), io::stderr(), values)
    }

    fn split(
        stdout: impl Write + Send + 'static,
        stderr: impl Write + Send + 'static,
        values: Vec<Vec<u8>>,
    ) -> io::Result<(Vec<Self>, Stdio, Stdio)> {
        let (out, out_writer) = UnixStream::pair()?;
        let (err, err_writer) = UnixStream::pair()?;
        let out = Self::reader(out, stdout, values.clone())?;
        match Self::reader(err, stderr, values) {
            Ok(err) => Ok((vec![out, err], fd(out_writer), fd(err_writer))),
            Err(error) => {
                drop(out_writer);
                let _ = finish_all(vec![out]);
                Err(error)
            }
        }
    }

    fn reader(
        input: UnixStream,
        sink: impl Write + Send + 'static,
        secrets: Vec<Vec<u8>>,
    ) -> io::Result<Self> {
        input.set_read_timeout(Some(Duration::from_millis(100)))?;
        let (done, signal) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("fastgate-output".into())
            .spawn(move || filter(input, sink, &secrets, signal))?;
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

fn same_capture_sink(out: impl AsFd, err: impl AsFd) -> io::Result<bool> {
    use rustix::fs::{FileType, OFlags, fcntl_getfl, fstat};
    let stdout = fstat(&out)?;
    let stderr = fstat(&err)?;
    if (stdout.st_dev, stdout.st_ino) != (stderr.st_dev, stderr.st_ino) {
        return Ok(false);
    }
    match FileType::from_raw_mode(stdout.st_mode) {
        FileType::Socket => Ok(true),
        FileType::Fifo => {
            let writable = |flags: OFlags| flags & OFlags::ACCMODE != OFlags::RDONLY;
            Ok(writable(fcntl_getfl(&out)?) && writable(fcntl_getfl(&err)?))
        }
        _ => Ok(false),
    }
}

fn fd(stream: UnixStream) -> Stdio {
    Stdio::from(OwnedFd::from(stream))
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
    mut input: UnixStream,
    mut output: impl Write,
    secrets: &[Vec<u8>],
    done: Receiver<()>,
) -> io::Result<()> {
    let mut pending = Vec::new();
    let mut chunk = [0_u8; 8192];
    let mut drain = Drain::Running;
    loop {
        drain.check(&done)?;
        match input.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => pending.extend_from_slice(&chunk[..n]),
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
        let keep = secrets.first().map_or(0, |value| value.len() - 1);
        write_filtered(&mut output, &mut pending, secrets, keep)?;
    }
    write_filtered(&mut output, &mut pending, secrets, 0)?;
    output.flush()
}

fn write_filtered(
    out: &mut impl Write,
    pending: &mut Vec<u8>,
    secrets: &[Vec<u8>],
    keep: usize,
) -> io::Result<()> {
    let mut clean = Vec::new();
    let mut at = 0;
    while at < pending.len().saturating_sub(keep) {
        if let Some(secret) = secrets.iter().find(|s| pending[at..].starts_with(s)) {
            clean.extend_from_slice(REDACTED);
            at += secret.len();
        } else {
            clean.push(pending[at]);
            at += 1;
        }
    }
    out.write_all(&clean)?;
    pending.drain(..at);
    Ok(())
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

    #[test]
    fn only_the_two_pipe_writers_share_a_capture_filter() {
        let (reader, writer) = io::pipe().expect("pipe");
        let other = writer.try_clone().expect("duplicate writer");
        assert!(same_capture_sink(&writer, &other).expect("identical writers"));
        assert!(!same_capture_sink(&writer, &reader).expect("read end"));
        assert!(!same_capture_sink(&reader, &writer).expect("read end"));
    }

    #[test]
    fn an_authorization_header_with_an_assignment_masks_the_bare_token() {
        let argv = [
            "tool".into(),
            "Authorization: Token token=synthetic-opaque".into(),
        ];
        let mut log = Vec::new();
        let mut pending = b"token alone: synthetic-opaque".to_vec();
        write_filtered(&mut log, &mut pending, &secrets(&argv), 0).expect("filter");
        assert_eq!(log, b"token alone: [redacted]");
    }

    #[test]
    fn a_credential_split_between_reads_never_reaches_the_log() {
        let values = vec![b"abcDEf".to_vec()];
        let mut log = Vec::new();
        let mut pending = b"pre abc".to_vec();
        write_filtered(&mut log, &mut pending, &values, 5).expect("first bytes");
        assert_eq!(log, b"pr");
        pending.extend_from_slice(b"DEf after");
        write_filtered(&mut log, &mut pending, &values, 0).expect("final bytes");
        assert_eq!(log, b"pre [redacted] after");
    }
}

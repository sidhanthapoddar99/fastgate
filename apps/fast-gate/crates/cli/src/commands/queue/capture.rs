//! Stream captured output through a filter before any of its bytes reach the retained file.
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::process::Stdio;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

pub(super) const INHERITED: &str = "_FASTGATE_REDACT_OUTPUT";

const REDACTED: &[u8] = b"[redacted]";

pub(super) struct Capture {
    done: Sender<()>,
    worker: std::thread::JoinHandle<io::Result<()>>,
}

impl Capture {
    pub(super) fn start(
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
        let (out, out_writer) = UnixStream::pair()?;
        let (err, err_writer) = UnixStream::pair()?;
        let out = Self::reader(out, io::stdout(), values.clone())?;
        let err = Self::reader(err, io::stderr(), values)?;
        Ok((vec![out, err], fd(out_writer), fd(err_writer)))
    }

    fn reader(
        input: UnixStream,
        sink: impl Write + Send + 'static,
        secrets: Vec<Vec<u8>>,
    ) -> io::Result<Self> {
        input.set_read_timeout(Some(Duration::from_millis(100)))?;
        let (done, signal) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("fast-gate-output".into())
            .spawn(move || filter(input, sink, &secrets, signal))?;
        Ok(Self { done, worker })
    }

    pub(super) fn finish(self) -> io::Result<()> {
        let _ = self.done.send(());
        self.worker
            .join()
            .map_err(|_| io::Error::other("the output filter stopped unexpectedly"))?
    }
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

fn sensitive(key: &[u8]) -> bool {
    let normalized: Vec<_> = key
        .iter()
        .map(|b| match b {
            b'-' => b'_',
            other => other.to_ascii_uppercase(),
        })
        .collect();
    [
        b"TOKEN".as_slice(),
        b"PASSWORD",
        b"PASSWD",
        b"SECRET",
        b"API_KEY",
        b"PRIVATE_KEY",
        b"CREDENTIAL",
        b"AUTHORIZATION",
        b"DATABASE_URL",
    ]
    .iter()
    .any(|part| normalized.windows(part.len()).any(|key| key == *part))
}

fn header(arg: &[u8]) -> Option<&[u8]> {
    let colon = arg.iter().position(|&b| b == b':')?;
    let key = arg[..colon].trim_ascii();
    (!key.is_empty()
        && key
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        && sensitive(key))
    .then(|| arg[colon + 1..].trim_ascii())
}

fn credential(value: &[u8]) -> &[u8] {
    let value = value.trim_ascii();
    let separator = value.iter().position(u8::is_ascii_whitespace);
    if let Some(at) = separator
        && [b"Bearer".as_slice(), b"Basic"]
            .iter()
            .any(|kind| value[..at].eq_ignore_ascii_case(kind))
    {
        return value[at..].trim_ascii();
    }
    value
}

fn assignment(arg: &[u8]) -> Option<(&[u8], &[u8])> {
    let eq = arg.iter().position(|&b| b == b'=')?;
    Some((&arg[..eq], &arg[eq + 1..]))
}

fn unquote(value: &[u8]) -> &[u8] {
    match value.trim_ascii() {
        [b'"', inner @ .., b'"'] => inner,
        value => value,
    }
}

fn secrets(argv: &[OsString]) -> Vec<Vec<u8>> {
    let mut secrets: Vec<_> = std::env::vars_os()
        .filter(|(key, _)| sensitive(key.as_encoded_bytes()))
        .flat_map(|(_, value)| {
            let raw = value.into_encoded_bytes();
            let token = credential(&raw).to_vec();
            [raw, token]
        })
        .collect();
    let mut value_next = false;
    for arg in argv.iter().skip(1).map(|arg| arg.as_encoded_bytes()) {
        if value_next {
            secrets.push(credential(arg).to_vec());
        }
        value_next = false;
        if let Some(value) = header(arg) {
            secrets.push(credential(value).to_vec());
        }
        if let Some((label, value)) = assignment(arg) {
            if let Some(value) = header(value) {
                let token = credential(value);
                secrets.push(token.to_vec());
                // Bearer and Basic supply the value directly, possibly with padding.
                if token == value
                    && let Some((_, inner)) = assignment(value)
                {
                    secrets.push(unquote(inner).to_vec());
                }
            }
            if sensitive(label) {
                secrets.push(credential(value).to_vec());
            }
        } else if arg.starts_with(b"-") && sensitive(arg) {
            value_next = true;
        }
    }
    secrets.retain(|value| !value.is_empty());
    secrets.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    secrets.dedup();
    secrets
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

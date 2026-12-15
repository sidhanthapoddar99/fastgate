//! What a parent and its long-lived case supervisor say over their control socket. The parent
//! sends each case as one frame: a four-byte little-endian length that carries the write ends of
//! the case's own stdout and stderr pipes, then NUL-terminated fields (the cap and the grace in
//! nanoseconds, the working folder, the argument count and the arguments, the variable count and
//! each name and value, then where to write what the case opens and the folders that this is
//! about). The supervisor answers each case with one line: `ok ` and the outcome
//! line, or `error ` and why it could not supervise the case, after which it ends.

use super::report::{self, Outcome};
use fastgate_opens::Scope;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, send, sendmsg,
};
use std::ffi::OsString;
use std::io::{self, IoSlice, IoSliceMut, Read};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The largest case frame either side accepts. Arguments and variables past this could not be
/// passed to a program anyway.
const FRAME_LIMIT: usize = 64 << 20;
/// The longest answer line the parent reads.
pub(super) const REPLY_LIMIT: usize = 4096;

/// One case as the parent sends it.
pub(super) struct Order<'a> {
    pub(super) cap: Duration,
    pub(super) grace: Duration,
    pub(super) isolated: bool,
    pub(super) removed: &'a [&'a str],
    pub(super) cwd: &'a Path,
    pub(super) argv: &'a [String],
    pub(super) environment: &'a [(String, String)],
    /// Record what the case opens: the file to write it to, and whose files it is about.
    pub(super) record: Option<(&'a Path, &'a Scope)>,
}

/// One case as the supervisor received it.
pub(super) struct Case {
    pub(super) cap: Duration,
    pub(super) grace: Duration,
    pub(super) isolated: bool,
    pub(super) removed: Vec<OsString>,
    pub(super) cwd: OsString,
    pub(super) argv: Vec<OsString>,
    pub(super) environment: Vec<(OsString, OsString)>,
    pub(super) record: Option<(PathBuf, Scope)>,
    pub(super) stdout: OwnedFd,
    pub(super) stderr: OwnedFd,
}

/// Sends one case with its output pipes. The pipes' write ends close here once sent, so only the
/// supervisor and the case hold them.
pub(super) fn send_case(
    control: &UnixStream,
    order: &Order<'_>,
    stdout: OwnedFd,
    stderr: OwnedFd,
) -> io::Result<()> {
    let payload = encode(order)?;
    let header = u32::try_from(payload.len())
        .map_err(|_| io::Error::other("the case request is too large"))?
        .to_le_bytes();
    let fds = [stdout.as_fd(), stderr.as_fd()];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut ancillary = SendAncillaryBuffer::new(&mut space);
    if !ancillary.push(SendAncillaryMessage::ScmRights(&fds)) {
        return Err(io::Error::other("the case pipes could not be attached"));
    }
    let sent = loop {
        match sendmsg(
            control,
            &[IoSlice::new(&header)],
            &mut ancillary,
            SendFlags::NOSIGNAL,
        ) {
            Err(rustix::io::Errno::INTR) => {}
            other => break other?,
        }
    };
    let mut rest = header[sent..].to_vec();
    rest.extend_from_slice(&payload);
    send_all(control, &rest)
}

fn send_all(control: &UnixStream, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        match send(control, bytes, SendFlags::NOSIGNAL) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(count) => bytes = &bytes[count..],
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn encode(request: &Order<'_>) -> io::Result<Vec<u8>> {
    let mut payload = Vec::new();
    let mut field = |bytes: &[u8]| {
        if bytes.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a case argument, variable or folder contains a NUL byte",
            ));
        }
        payload.extend_from_slice(bytes);
        payload.push(0);
        Ok(())
    };
    field(request.cap.as_nanos().to_string().as_bytes())?;
    field(request.grace.as_nanos().to_string().as_bytes())?;
    field(if request.isolated { b"1" } else { b"0" })?;
    field(request.removed.len().to_string().as_bytes())?;
    for name in request.removed {
        field(name.as_bytes())?;
    }
    field(request.cwd.as_os_str().as_bytes())?;
    field(request.argv.len().to_string().as_bytes())?;
    for argument in request.argv {
        field(argument.as_bytes())?;
    }
    field(request.environment.len().to_string().as_bytes())?;
    for (name, value) in request.environment {
        field(name.as_bytes())?;
        field(value.as_bytes())?;
    }
    let record = request.record.into_iter().flat_map(|(file, scope)| {
        let shared = scope.shared.iter().map(PathBuf::as_path);
        [file, &scope.root, &scope.own].into_iter().chain(shared)
    });
    let record: Vec<_> = record.collect();
    field(record.len().to_string().as_bytes())?;
    for path in record {
        field(path.as_os_str().as_bytes())?;
    }
    if payload.len() > FRAME_LIMIT {
        return Err(io::Error::other("the case request is too large"));
    }
    Ok(payload)
}

/// Receives the next case, or `None` once the parent closed its end between cases.
pub(super) fn receive_case(control: &UnixStream) -> io::Result<Option<Case>> {
    let mut header = [0; 4];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut ancillary = RecvAncillaryBuffer::new(&mut space);
    let received = loop {
        match recvmsg(
            control,
            &mut [IoSliceMut::new(&mut header)],
            &mut ancillary,
            RecvFlags::CMSG_CLOEXEC,
        ) {
            Err(rustix::io::Errno::INTR) => {}
            other => break other?,
        }
    };
    let mut fds = Vec::new();
    for message in ancillary.drain() {
        if let RecvAncillaryMessage::ScmRights(rights) = message {
            fds.extend(rights);
        }
    }
    if received.bytes == 0 && fds.is_empty() {
        return Ok(None);
    }
    if received.flags.contains(ReturnFlags::CTRUNC) {
        return Err(io::Error::other("the case pipes arrived cut short"));
    }
    let [stdout, stderr] = <[OwnedFd; 2]>::try_from(fds)
        .map_err(|_| io::Error::other("a case arrived without its two output pipes"))?;
    let mut reader = control;
    reader.read_exact(&mut header[received.bytes..])?;
    let length = u32::from_le_bytes(header) as usize;
    if length > FRAME_LIMIT {
        return Err(io::Error::other("the case request is too large"));
    }
    let mut payload = vec![0; length];
    reader.read_exact(&mut payload)?;
    decode(&payload, stdout, stderr).map(Some)
}

fn decode(payload: &[u8], stdout: OwnedFd, stderr: OwnedFd) -> io::Result<Case> {
    let body = payload.strip_suffix(&[0]).ok_or_else(invalid)?;
    let mut fields = Fields(body.split(|byte| *byte == 0));
    let cap = fields.duration()?;
    let grace = fields.duration()?;
    let isolated = match fields.next()? {
        b"1" => true,
        b"0" => false,
        _ => return Err(invalid()),
    };
    let removed_count = fields.count()?;
    let removed = (0..removed_count)
        .map(|_| fields.text())
        .collect::<io::Result<Vec<_>>>()?;
    let cwd = fields.text()?;
    let argc = fields.count()?;
    let argv = (0..argc)
        .map(|_| fields.text())
        .collect::<io::Result<Vec<_>>>()?;
    let count = fields.count()?;
    let environment = (0..count)
        .map(|_| Ok((fields.text()?, fields.text()?)))
        .collect::<io::Result<Vec<_>>>()?;
    let count = fields.count()?;
    let mut record = (0..count)
        .map(|_| fields.text().map(PathBuf::from))
        .collect::<io::Result<Vec<_>>>()?
        .into_iter();
    let record = record.next().map(|file| {
        let (root, own) = record.next().zip(record.next()).ok_or_else(invalid)?;
        let shared = record.collect();
        io::Result::Ok((file, Scope { root, own, shared }))
    });
    let record = record.transpose()?;
    if fields.0.next().is_some() || argv.is_empty() {
        return Err(invalid());
    }
    Ok(Case {
        cap,
        grace,
        isolated,
        removed,
        cwd,
        argv,
        environment,
        record,
        stdout,
        stderr,
    })
}

fn invalid() -> io::Error {
    io::Error::other("invalid case request")
}

struct Fields<'a, I: Iterator<Item = &'a [u8]>>(I);

impl<'a, I: Iterator<Item = &'a [u8]>> Fields<'a, I> {
    fn next(&mut self) -> io::Result<&'a [u8]> {
        self.0.next().ok_or_else(invalid)
    }

    fn text(&mut self) -> io::Result<OsString> {
        self.next().map(|bytes| OsString::from_vec(bytes.to_vec()))
    }

    fn number(&mut self) -> io::Result<u64> {
        std::str::from_utf8(self.next()?)
            .ok()
            .and_then(|text| text.parse().ok())
            .ok_or_else(invalid)
    }

    fn duration(&mut self) -> io::Result<Duration> {
        self.number().map(Duration::from_nanos)
    }

    fn count(&mut self) -> io::Result<usize> {
        usize::try_from(self.number()?).map_err(|_| invalid())
    }
}

/// The supervisor's answer for one case.
pub(super) fn answer(control: &UnixStream, outcome: &io::Result<Outcome>) -> io::Result<()> {
    let line = match outcome {
        Ok(outcome) => format!("ok {}", outcome.line()),
        Err(error) => format!("error {}\n", error.to_string().replace(['\n', '\r'], " ")),
    };
    send_all(control, line.as_bytes())
}

/// Reads a whole answer line: the case's outcome, or why the supervisor could not give one.
pub(super) fn read_answer(line: &[u8]) -> io::Result<Result<Outcome, String>> {
    if let Some(outcome) = line.strip_prefix(b"ok ") {
        return report::Outcome::parse(outcome).map(Ok);
    }
    line.strip_prefix(b"error ")
        .and_then(|why| why.strip_suffix(b"\n"))
        .map(|why| Err(String::from_utf8_lossy(why).into_owned()))
        .ok_or_else(|| io::Error::other("invalid case supervisor answer"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_case_crosses_the_socket_whole_with_its_pipes() {
        let (parent, supervisor) = UnixStream::pair().unwrap();
        let argv = ["/bin/echo".to_owned(), "a b".to_owned(), String::new()];
        let environment = [("NAME".to_owned(), "=value=".to_owned())];
        let scope = Scope {
            root: "/repo".into(),
            own: "/run".into(),
            shared: vec!["/tmp/1".into(), "/tmp/2".into()],
        };
        let request = Order {
            argv: &argv,
            environment: &environment,
            cwd: Path::new("/tmp"),
            cap: Duration::from_nanos(7),
            grace: Duration::from_secs(2),
            isolated: true,
            removed: &["LC_ALL"],
            record: Some((Path::new("/run/opened"), &scope)),
        };
        let (mut out, out_write) = std::io::pipe().unwrap();
        let (_err, err_write) = std::io::pipe().unwrap();
        send_case(&parent, &request, out_write.into(), err_write.into()).unwrap();
        let case = receive_case(&supervisor).unwrap().expect("a case");
        assert_eq!(case.cap, Duration::from_nanos(7));
        assert_eq!(case.grace, Duration::from_secs(2));
        assert!(case.isolated);
        assert_eq!(case.removed, [OsString::from("LC_ALL")]);
        assert_eq!(case.cwd, "/tmp");
        assert_eq!(case.argv, ["/bin/echo", "a b", ""]);
        assert_eq!(
            case.environment,
            [(OsString::from("NAME"), OsString::from("=value="))]
        );
        assert_eq!(case.record, Some(("/run/opened".into(), scope)));
        std::io::Write::write_all(&mut std::fs::File::from(case.stdout), b"seen").unwrap();
        drop(case.stderr);
        let mut seen = String::new();
        out.read_to_string(&mut seen).unwrap();
        assert_eq!(
            seen, "seen",
            "the write end crossed and was the only one left"
        );
        drop(parent);
        assert!(receive_case(&supervisor).unwrap().is_none());
    }

    #[test]
    fn an_answer_reads_back_as_an_outcome_or_a_reason() {
        let (parent, supervisor) = UnixStream::pair().unwrap();
        let outcome = Outcome {
            cpu: None,
            peak_bytes: Some(4096),
            raw_status: 0,
            wall: Duration::from_nanos(5),
            timed_out: false,
            leaked: false,
            survivors: false,
        };
        answer(&supervisor, &Ok(outcome)).unwrap();
        answer(&supervisor, &Err(io::Error::other("no\nprogram"))).unwrap();
        drop(supervisor);
        let mut text = Vec::new();
        (&parent).read_to_end(&mut text).unwrap();
        let lines: Vec<_> = text.split_inclusive(|byte| *byte == b'\n').collect();
        assert_eq!(read_answer(lines[0]).unwrap(), Ok(outcome));
        assert_eq!(read_answer(lines[1]).unwrap(), Err("no program".into()));
        assert!(read_answer(b"maybe\n").is_err());
    }
}

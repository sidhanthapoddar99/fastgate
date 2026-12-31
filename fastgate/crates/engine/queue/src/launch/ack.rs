//! The launcher's reserved acknowledgement. The owner line binds every event to a particular
//! invocation and its enclosing lease registration.

use super::ack_name;
use crate::scope::SliceMemory;
use crate::store::Store;
use fastgate_base::bounded_io;
use fastgate_base::deadline::MonotonicDeadline;
use fastgate_base::fs::record_lock::RecordLock;
use fastgate_schedule::model::Registration;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The error a startup step past its deadline gives: the system's own timed-out error.
fn timed_out() -> std::io::Error {
    crate::machine::procs::timed_out()
}

const AUTHORIZATION_TIMEOUT: Duration = Duration::from_secs(5);
const RECEIPT_POLL: Duration = Duration::from_millis(10);

/// How the command's start went, the acknowledgement's first line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Start {
    /// No payload yet. The launcher is waiting within the command's memory deadline.
    WaitingForMemory,
    /// The final memory sample passed and the payload gate is being released.
    Authorizing,
    /// The command started, as process `pid` with start time `start`.
    Started(u32, u64),
    Cancelled,
    Failed(String),
    Uncertain,
}

/// What the launcher wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Ack {
    pub start: Start,
    pub scope_invocation: Option<String>,
    pub retired: Option<String>,
    pub temp: Option<super::TempUsage>,
    pub write_cap: Option<&'static str>,
    pub handoff_wait: Option<HandoffWait>,
    pub interrupted: bool,
    pub trouble: Option<String>,
    pub ledger_warning: Option<String>,
    pub left: usize,
    pub end: Option<ExitStatus>,
    pub memory: Option<SliceMemory>,
}

/// Reserve before spawning. Exclusive creation, a process-local counter and the durable sequence
/// keep simultaneous launches, including ones sharing an inherited registration, independent.
pub(super) fn reserve_ack(
    store: &Store,
    registration: &Registration,
) -> fastgate_diag::Result<PathBuf> {
    let parent = std::path::absolute(store.dir("launch"))
        .map_err(|e| crate::store::io(store.root(), "resolved", &e))?;
    let uuid = Path::new(fastgate_base::random::SOURCE);
    loop {
        let nonce =
            fastgate_base::random::uuid().map_err(|e| crate::store::io(uuid, "read", &e))?;
        let nonce = nonce.trim();
        if nonce.len() != 36 || !nonce.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
            return Err(crate::store::io(
                uuid,
                "read",
                &std::io::Error::other("invalid launch nonce"),
            ));
        }
        let name = format!("{}+{nonce}.ack", registration.run);
        let path = parent.join(name);
        let result = AckFile::create(&path).and_then(|mut file| {
            let owner = owner(&path, registration.seq)
                .map_err(|error| std::io::Error::other(error.cause))?;
            file.line(&owner)
        });
        match result {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(crate::store::io(&path, "reserved", &e)),
        }
    }
}

fn owner(path: &Path, seq: u64) -> fastgate_diag::Result<String> {
    let boot = crate::store::boot_id()?;
    Ok(format!("owner {boot} {seq} {}", ack_name(path)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StartupPhase {
    Reserved,
    Authorized,
}

/// A reserved acknowledgement is claimed once and then receives complete event lines.
pub(super) enum AckFile {
    New(std::fs::File),
    /// Locked as a record, because the starter reads it while the launcher holds it, and a lock
    /// over its bytes would fail every such read on Windows.
    Locked(Arc<RecordLock>),
}

impl AckFile {
    fn create(path: &Path) -> std::io::Result<Self> {
        let mut options = std::fs::OpenOptions::new();
        options.append(true).create_new(true);
        fastgate_base::fs::file::no_follow(&mut options, false)
            .open(path)
            .map(Self::New)
    }

    fn file(&self) -> &std::fs::File {
        match self {
            Self::New(file) => file,
            Self::Locked(lock) => lock.file(),
        }
    }

    /// Publish startup permission only after the starter has a child handle.
    #[cfg(test)]
    pub(super) fn authorize(
        path: &Path,
        seq: u64,
        cutoff: Option<MonotonicDeadline>,
    ) -> std::io::Result<()> {
        Self::authorize_if(path, seq, cutoff, || true).map(drop)
    }

    pub(super) fn authorize_if(
        path: &Path,
        seq: u64,
        cutoff: Option<MonotonicDeadline>,
        permitted: impl FnOnce() -> bool + Send + 'static,
    ) -> std::io::Result<bool> {
        let deadline = Self::startup_deadline(cutoff);
        let mut file = Self::wait_reserved(path, seq, StartupPhase::Reserved, deadline)?;
        let authorize = move || {
            if deadline.remaining().is_zero() {
                return Err(timed_out());
            }
            if !permitted() {
                return Ok(false);
            }
            file.line("authorized")?;
            Ok(true)
        };
        #[cfg(test)]
        let stall = crate::stalls::take(crate::stalls::Point::StartupAck);
        bounded_io::write_before(deadline, move || {
            #[cfg(test)]
            crate::stalls::hold(stall);
            authorize()
        })
    }

    pub(super) fn claim(
        path: &Path,
        seq: u64,
        cutoff: Option<MonotonicDeadline>,
    ) -> std::io::Result<Self> {
        let deadline = Self::startup_deadline(cutoff);
        let mut file = Self::wait_reserved(path, seq, StartupPhase::Authorized, deadline)?;
        bounded_io::write_before(deadline, move || {
            file.line("ready")?;
            Ok(file)
        })
    }

    fn startup_deadline(cutoff: Option<MonotonicDeadline>) -> MonotonicDeadline {
        let cap = cutoff.unwrap_or_else(|| {
            MonotonicDeadline::after(AUTHORIZATION_TIMEOUT).expect("ACK window")
        });
        bounded_io::call_cutoff().map_or(cap, |end| cap.min(end))
    }

    fn wait_reserved(
        path: &Path,
        seq: u64,
        phase: StartupPhase,
        deadline: MonotonicDeadline,
    ) -> std::io::Result<Self> {
        poll_receipt(deadline, || {
            let owned = path.to_path_buf();
            bounded_io::read_before(deadline, move || Self::open_reserved(&owned, seq, phase))
        })
    }

    fn open_reserved(path: &Path, seq: u64, phase: StartupPhase) -> std::io::Result<Option<Self>> {
        let mut options = std::fs::OpenOptions::new();
        options.read(true).append(true);
        let file = fastgate_base::fs::file::no_follow(&mut options, true).open(path)?;
        if !file.metadata()?.is_file() {
            return Err(std::io::Error::other("the acknowledgement is invalid"));
        }
        let lock = match RecordLock::try_exclusive(file, path) {
            Ok(lock) => lock,
            Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
            Err(e) => return Err(std::io::Error::other(e)),
        };
        let owner = owner(path, seq).map_err(|d| std::io::Error::other(d.cause))?;
        let pending = format!("{owner}\n");
        let ready = format!("{pending}authorized\n");
        let bytes = fastgate_base::bounded_io::bytes(
            lock.file(),
            ready.len(),
            fastgate_base::bounded_io::READ_TIMEOUT,
        )?;
        if phase == StartupPhase::Authorized && bytes == pending.as_bytes() {
            return Ok(None);
        }
        let expected = match phase {
            StartupPhase::Authorized => ready,
            StartupPhase::Reserved => pending,
        };
        if bytes == expected.as_bytes() {
            Ok(Some(Self::Locked(Arc::new(lock))))
        } else {
            Err(std::io::Error::other(
                "the acknowledgement has another owner or has already moved",
            ))
        }
    }

    pub(super) fn line(&mut self, text: &str) -> std::io::Result<()> {
        let one = text.replace('\n', " ");
        self.file().write_all(format!("{one}\n").as_bytes())
    }

    pub(super) fn end(
        &mut self,
        status: ExitStatus,
        memory: Option<&SliceMemory>,
    ) -> std::io::Result<()> {
        let raw = crate::machine::procs::status_raw(status);
        match memory {
            Some(memory) => self.line(&format!("end {raw} {}", serde_json::to_string(memory)?)),
            None => self.line(&format!("end {raw}")),
        }
    }
}

/// Notices can alternate if memory drops during attachment or authorization.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StartNote {
    Opening,
    Waiting,
    Authorizing,
}

/// A successful handoff that had to retry before authorizing the payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandoffWait {
    pub retries: u64,
    pub wait_ms: u64,
    pub reason: String,
}

#[derive(Default)]
struct Retries(Option<(Instant, u64, String)>);

impl Retries {
    fn record(&mut self, now: Instant, why: &str) {
        let (_, attempts, reason) = self.0.get_or_insert_with(|| (now, 0, String::new()));
        *attempts = attempts.saturating_add(1);
        *reason = why.chars().take(512).collect();
    }

    fn report(self, now: Instant) -> Option<HandoffWait> {
        self.0.map(|(since, retries, reason)| HandoffWait {
            retries,
            wait_ms: fastgate_base::time::millis(now.duration_since(since)),
            reason,
        })
    }
}

pub(super) struct StartNotes<'a> {
    file: &'a mut AckFile,
    path: &'a Path,
    phase: StartNote,
    retries: Retries,
}

impl<'a> StartNotes<'a> {
    pub(super) fn new(file: &'a mut AckFile, path: &'a Path) -> Self {
        Self {
            file,
            path,
            phase: StartNote::Opening,
            retries: Retries::default(),
        }
    }

    pub(super) fn blocked(&mut self, why: &str) -> fastgate_diag::Result<()> {
        self.retries.record(Instant::now(), why);
        self.publish(StartNote::Waiting)
    }

    pub(super) fn handoff_wait(self) -> Option<HandoffWait> {
        self.retries.report(Instant::now())
    }

    pub(super) fn publish(&mut self, next: StartNote) -> fastgate_diag::Result<()> {
        if self.phase == next {
            return Ok(());
        }
        let line = match next {
            StartNote::Waiting => "waiting-memory",
            StartNote::Authorizing => "authorizing",
            StartNote::Opening => unreachable!("the opening receipt is written at claim"),
        };
        self.file
            .line(line)
            .map_err(|e| crate::store::io(self.path, "marked with its startup state", &e))?;
        self.phase = next;
        Ok(())
    }
}

fn poll_receipt(
    deadline: MonotonicDeadline,
    mut open: impl FnMut() -> std::io::Result<Option<AckFile>>,
) -> std::io::Result<AckFile> {
    while !deadline.remaining().is_zero() {
        if let Some(file) = open()?
            && !deadline.remaining().is_zero()
        {
            return Ok(file);
        }
        fastgate_base::trace::record_poll_wakeup();
        std::thread::sleep(RECEIPT_POLL.min(deadline.remaining()));
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        "launcher authorization deadline elapsed",
    ))
}

/// Why a receipt gives no answer.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Unread {
    /// The read did not end in time, which says nothing about the receipt.
    Late(String),
    Wrong(String),
}

impl std::fmt::Display for Unread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::Late(why) | Self::Wrong(why)) = self;
        f.write_str(why)
    }
}

impl From<String> for Unread {
    fn from(why: String) -> Self {
        Self::Wrong(why)
    }
}

pub(super) fn launcher_ready(path: &Path, seq: u64) -> Result<bool, Unread> {
    let Some(text) = read_receipt(path)? else {
        return Ok(false);
    };
    Ok(claimed_lines(path, seq, &text)?.is_some())
}

fn read_receipt(path: &Path) -> Result<Option<String>, Unread> {
    let owned = path.to_path_buf();
    #[cfg(test)]
    let stall = crate::stalls::take(crate::stalls::Point::StartupAckRead);
    let text = bounded_io::with_deadline(move || {
        #[cfg(test)]
        crate::stalls::hold(stall);
        bounded_io::text_now(&owned)
    });
    match text {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => {
            let why = format!("{} cannot be read: {e}", path.display());
            Err(match e.kind() {
                std::io::ErrorKind::TimedOut => Unread::Late(why),
                _ => Unread::Wrong(why),
            })
        }
    }
}

/// As [`read_ack`], for a run that has ended and has no answer but this one. A read that comes too
/// late is asked again until `end`.
pub(super) fn read_ack_until(path: &Path, seq: u64, end: Instant) -> Result<Option<Ack>, Unread> {
    bounded_io::within(Some(end), || {
        loop {
            match read_ack(path, seq) {
                Err(Unread::Late(_)) if Instant::now() < end => {}
                read => return read,
            }
        }
    })
}

fn claimed_lines<'a>(
    path: &Path,
    seq: u64,
    text: &'a str,
) -> Result<Option<std::str::Lines<'a>>, String> {
    let mut lines = text.lines();
    let owner = owner(path, seq).map_err(|d| d.cause)?;
    if lines.next() != Some(owner.as_str()) {
        return Err(format!(
            "{} holds another launch's acknowledgement",
            path.display()
        ));
    }
    let phase = match lines.next() {
        Some("authorized") => lines.next(),
        old => old,
    };
    match phase {
        Some("ready") => Ok(Some(lines)),
        None => Ok(None),
        _ => Err(format!("{} was not claimed by a launcher", path.display())),
    }
}

/// The start line also names the launcher scope's activation, so a waiter can still verify a
/// kill that systemd recorded for it after the launcher itself was killed.
pub(super) fn started_line(pid: u32, birth: u64, scope_invocation: Option<&str>) -> String {
    match scope_invocation {
        Some(invocation) => format!("started {pid} {birth} {invocation}"),
        None => format!("started {pid} {birth}"),
    }
}

fn parse_started(rest: &str) -> Option<(Start, Option<String>)> {
    let mut fields = rest.split(' ');
    let pid = fields.next()?.parse().ok()?;
    let birth = fields.next()?.parse().ok()?;
    let invocation = match fields.next() {
        Some(id) if crate::machine::units::systemd::client::valid_invocation(id) => {
            Some(id.to_owned())
        }
        Some(_) => return None,
        None => None,
    };
    fields
        .next()
        .is_none()
        .then_some((Start::Started(pid, birth), invocation))
}

/// What the launcher at the given path wrote, or None when it has no start event yet.
pub(super) fn read_ack(path: &Path, seq: u64) -> Result<Option<Ack>, Unread> {
    let Some(text) = read_receipt(path)? else {
        return Ok(None);
    };
    let Some(mut lines) = claimed_lines(path, seq, &text)? else {
        return Ok(None);
    };
    let Some(mut first) = lines.next() else {
        return Ok(None);
    };
    while matches!(first, "waiting-memory" | "authorizing") {
        let Some(next) = lines.next() else { break };
        first = next;
    }
    let odd = |line: &str| format!("{} holds `{line}`", path.display());
    let (start, scope_invocation) = start_of(first).ok_or_else(|| odd(first))?;
    let mut ack = Ack {
        start,
        scope_invocation,
        retired: None,
        temp: None,
        write_cap: None,
        handoff_wait: None,
        interrupted: false,
        trouble: None,
        ledger_warning: None,
        left: 0,
        end: None,
        memory: None,
    };
    for line in lines {
        read_event(&mut ack, line).ok_or_else(|| odd(line))?;
    }
    Ok(Some(ack))
}

fn start_of(first: &str) -> Option<(Start, Option<String>)> {
    let start = match first.split_once(' ') {
        None if first == "waiting-memory" => Start::WaitingForMemory,
        None if first == "authorizing" => Start::Authorizing,
        None if first == "cancelled" => Start::Cancelled,
        None if first == "unknown" => Start::Uncertain,
        Some(("failed", why)) => Start::Failed(why.to_owned()),
        Some(("started", rest)) => return parse_started(rest),
        _ => return None,
    };
    Some((start, None))
}

/// Applies one line after the start event, or None when the line does not belong there.
fn read_event(ack: &mut Ack, line: &str) -> Option<()> {
    match line.split_once(' ') {
        None if line == "interrupted" => ack.interrupted = true,
        Some(("retired", why)) => ack.retired = Some(why.to_owned()),
        Some(("write-cap", mode))
            if ack.write_cap.is_none() && matches!(ack.start, Start::Started(..)) =>
        {
            ack.write_cap = Some(match mode {
                "enforced" => "enforced",
                "sampled" => "sampled",
                _ => return None,
            });
        }
        Some(("tmpfs", rest)) if ack.temp.is_none() => {
            ack.temp = Some(super::TempUsage::from_line(rest)?);
        }
        Some(("handoff-wait", rest))
            if ack.handoff_wait.is_none() && matches!(ack.start, Start::Started(..)) =>
        {
            ack.handoff_wait = Some(serde_json::from_str(rest).ok()?);
        }
        Some(("trouble", why)) => ack.trouble = Some(why.to_owned()),
        Some(("ledger-warn", why)) => ack.ledger_warning = Some(why.to_owned()),
        Some(("left", n)) => ack.left = n.parse().ok()?,
        Some(("end", result))
            if ack.end.is_none() && matches!(ack.start, Start::Started(..) | Start::Uncertain) =>
        {
            let (raw, memory) = result
                .split_once(' ')
                .map_or((result, None), |(raw, memory)| (raw, Some(memory)));
            ack.end = Some(crate::machine::procs::status_from_raw(raw.parse().ok()?));
            if let Some(data) = memory {
                // A launcher of another build may add fields, which the reader ignores.
                ack.memory = Some(serde_json::from_str(data).ok()?);
            }
        }
        _ => return None,
    }
    Some(())
}

#[cfg(test)]
mod deadline_tests;

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// A bounded writer can finish after the caller times out. Keep its share of the guard
    /// until that write is over, so another writer cannot take the lock during it.
    fn share_writer(file: &AckFile) -> std::io::Result<AckFile> {
        match file {
            AckFile::New(file) => file.try_clone().map(AckFile::New),
            AckFile::Locked(lock) => Ok(AckFile::Locked(Arc::clone(lock))),
        }
    }

    #[test]
    fn scoped_terminal_evidence_remains_readable_across_launcher_versions() {
        let old = concat!(
            r#"{"owner":{"kind":"owned","device":1,"inode":2,"invocation":"0123456789abcdef0123456789abcdef"},"#,
            r#""kills":0,"local_oom":0,"local_max":0,"max":0,"cpu_usec":22}"#
        );
        let memory = serde_json::from_str::<SliceMemory>(old).expect("old wire data");
        let timed = old.replace(
            r#""cpu_usec":22}"#,
            r#""cpu_usec":22,"payload_timing":{"released":1,"exited":2}}"#,
        );
        assert_ne!(timed, old);
        let read = serde_json::from_str::<SliceMemory>(&timed).expect("a field it does not know");
        assert_eq!(read, memory);
    }

    #[test]
    fn the_receipt_can_return_from_authorization_to_waiting_and_then_start() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(dir.path()).expect("queue");
        let reg = Registration {
            run: fastgate_base::RunId::new("reserve-wait").expect("id"),
            seq: 1,
            ledger_root: None,
        };
        let path = reserve_ack(&store, &reg).expect("reserve");
        AckFile::authorize(&path, reg.seq, None).expect("authorize owner");
        let mut ack = AckFile::claim(&path, reg.seq, None).expect("claim");
        let mut notes = StartNotes::new(&mut ack, &path);
        for (note, expected) in [
            (StartNote::Waiting, Start::WaitingForMemory),
            (StartNote::Authorizing, Start::Authorizing),
            (StartNote::Waiting, Start::WaitingForMemory),
            (StartNote::Authorizing, Start::Authorizing),
        ] {
            notes.publish(note).expect("state");
            let seen = read_ack(&path, reg.seq).expect("receipt").expect("phase");
            assert_eq!(seen.start, expected);
        }
        ack.line("started 7 12").expect("start");
        let seen = read_ack(&path, reg.seq).expect("receipt").expect("start");
        assert_eq!(seen.start, Start::Started(7, 12));
    }

    #[test]
    fn confirmed_handoff_keeps_all_retries_in_its_owned_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let reg = Registration {
            run: fastgate_base::RunId::new("retry").unwrap(),
            seq: 1,
            ledger_root: None,
        };
        let path = reserve_ack(&store, &reg).unwrap();
        AckFile::authorize(&path, reg.seq, None).unwrap();
        let mut ack = AckFile::claim(&path, reg.seq, None).unwrap();
        let start = Instant::now();
        let mut notes = StartNotes::new(&mut ack, &path);
        for (ms, why) in [
            (0, "cap fell"),
            (50, "older reservation has priority"),
            (110, "older run is live"),
        ] {
            notes.retries.record(start + Duration::from_millis(ms), why);
            notes.publish(StartNote::Waiting).unwrap();
        }
        notes.publish(StartNote::Authorizing).unwrap();
        let stats = notes
            .retries
            .report(start + Duration::from_millis(160))
            .unwrap();
        ack.line("started 7 12").unwrap();
        ack.line(&format!(
            "handoff-wait {}",
            serde_json::to_string(&stats).unwrap()
        ))
        .unwrap();
        ack.line("end 0").unwrap();
        let seen = read_ack(&path, reg.seq).unwrap().unwrap();
        assert_eq!(
            seen.handoff_wait,
            Some(HandoffWait {
                retries: 3,
                wait_ms: 160,
                reason: "older run is live".to_owned(),
            })
        );
        assert!(seen.end.unwrap().success());
        assert!(read_ack(&path, reg.seq + 1).is_err());
    }

    #[test]
    fn inherited_launches_never_consume_each_others_acknowledgement() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(dir.path()).expect("queue");
        let reg = Registration {
            run: fastgate_base::RunId::new("outer").expect("id"),
            seq: 19,
            ledger_root: None,
        };
        let a = reserve_ack(&store, &reg).expect("first");
        let b = reserve_ack(&store, &reg).expect("second");
        assert_ne!(a, b);
        assert_eq!(read_ack(&a, reg.seq), Ok(None));
        AckFile::authorize(&a, reg.seq, None).expect("authorize");
        assert_eq!(read_ack(&a, reg.seq), Ok(None));
        assert!(AckFile::authorize(&a, reg.seq, None).is_err());
        let mut claimed = AckFile::claim(&a, reg.seq, None).expect("first claim");
        claimed.line("started 7 12").expect("started");
        claimed.line("end 0").expect("end");
        drop(claimed);
        assert!(AckFile::claim(&a, reg.seq, None).is_err());
        assert!(AckFile::claim(&b, reg.seq + 1, None).is_err());
        assert_eq!(read_ack(&b, reg.seq), Ok(None));
        assert_ne!(read_ack(&a, reg.seq), Ok(None));
    }

    #[test]
    fn authorization_retries_a_contended_receipt_until_the_lock_is_released() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(dir.path()).expect("queue");
        let reg = Registration {
            run: fastgate_base::RunId::new("contended").expect("id"),
            seq: 20,
            ledger_root: None,
        };
        let path = reserve_ack(&store, &reg).expect("reserve");
        let held = std::fs::File::open(&path).expect("open receipt");
        held.lock().expect("hold receipt");
        let mut held = Some(held);
        let mut author = poll_receipt(
            MonotonicDeadline::after(AUTHORIZATION_TIMEOUT).expect("ACK window"),
            || {
                let read = AckFile::open_reserved(&path, reg.seq, StartupPhase::Reserved);
                if let Some(held) = held.take() {
                    assert!(
                        matches!(read, Ok(None)),
                        "the first poll must see contention"
                    );
                    held.unlock().expect("release the held receipt");
                }
                read
            },
        )
        .expect("authorize before the deadline");
        author.line("authorized").expect("authorizes");
        let _inherited = author
            .file()
            .try_clone()
            .expect("duplicate the receipt descriptor");
        drop(author);
        assert!(AckFile::claim(&path, reg.seq, None).is_ok());
    }

    #[test]
    fn a_receipt_stays_locked_until_its_last_writer_finishes() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(dir.path()).expect("queue");
        let reg = Registration {
            run: fastgate_base::RunId::new("last-writer").expect("id"),
            seq: 21,
            ledger_root: None,
        };
        let path = reserve_ack(&store, &reg).expect("reserve");
        let open = || AckFile::open_reserved(&path, reg.seq, StartupPhase::Reserved);
        let author = open().expect("open").expect("lock the receipt");
        let _inherited = author
            .file()
            .try_clone()
            .expect("duplicate the receipt descriptor");
        let mut writer = share_writer(&author).expect("share with a bounded writer");
        drop(author);
        assert!(
            open().expect("open").is_none(),
            "the writer still owns the receipt"
        );
        writer.line("authorized").expect("finish the write");
        drop(writer);
        assert!(AckFile::claim(&path, reg.seq, None).is_ok());
    }

    #[test]
    fn an_acknowledgement_is_never_written_through_a_link_and_an_odd_one_is_an_error() {
        let dir = tempfile::tempdir().expect("temp");
        let target = dir.path().join("target");
        std::fs::write(&target, b"keep").expect("write");
        let ack = dir.path().join("a.ack");
        std::os::unix::fs::symlink(&target, &ack).expect("link");
        assert!(AckFile::create(&ack).is_err());
        assert_eq!(std::fs::read(&target).expect("read"), b"keep");
        let odd = dir.path().join("odd.ack");
        std::fs::write(&odd, "started 1 2\nsomething else\n").expect("write");
        assert!(read_ack(&odd, 1).is_err());
        assert_eq!(read_ack(&dir.path().join("none.ack"), 1), Ok(None));
        let text = format!(
            "{}\nready\nstarted 1 2\nretired low\nend 3840\n",
            owner(&odd, 1).expect("current owner")
        );
        std::fs::write(&odd, text).expect("write");
        let read = read_ack(&odd, 1).expect("reads").expect("written");
        assert_eq!(read.start, Start::Started(1, 2));
        assert_eq!(read.retired.as_deref(), Some("low"));
        assert_eq!(read.end.and_then(|s| s.code()), Some(15));
    }

    #[test]
    fn the_start_line_carries_only_a_valid_scope_activation() {
        let id = "0123456789abcdef0123456789abcdef";
        let line = started_line(7, 12, Some(id));
        let rest = line.strip_prefix("started ").expect("start line");
        assert_eq!(
            parse_started(rest),
            Some((Start::Started(7, 12), Some(id.to_owned())))
        );
        assert_eq!(parse_started("7 12"), Some((Start::Started(7, 12), None)));
        assert_eq!(parse_started("7 12 not-an-invocation"), None);
        assert_eq!(parse_started(&format!("7 12 {id} extra")), None);
        assert_eq!(parse_started("7"), None);
    }

    #[test]
    fn retired_owner_gone_parses_as_a_valid_ended_acknowledgement() {
        let dir = tempfile::tempdir().expect("temp");
        let ack = dir.path().join("owner-gone.ack");
        let text = format!(
            "{}\nready\nstarted 1 2\nretired owner gone\nend 9\n",
            owner(&ack, 1).expect("current owner")
        );
        std::fs::write(&ack, text).expect("write");
        let read = read_ack(&ack, 1).expect("valid ack").expect("present");
        assert_eq!(read.retired.as_deref(), Some("owner gone"));
        assert!(read.end.is_some());
    }

    #[test]
    fn a_ledger_warning_keeps_a_green_acknowledgement_green() {
        let dir = tempfile::tempdir().expect("temp");
        let ack = dir.path().join("warn.ack");
        let text = format!(
            "{}\nready\nstarted 1 2\nledger-warn the session's ledger exceeds 1 MiB\nend 0\n",
            owner(&ack, 1).expect("current owner")
        );
        std::fs::write(&ack, text).expect("write");
        let read = read_ack(&ack, 1).expect("valid ack").expect("present");
        assert!(read.trouble.is_none());
        assert_eq!(
            read.ledger_warning.as_deref(),
            Some("the session's ledger exceeds 1 MiB")
        );
        assert!(read.end.is_some_and(|s| s.success()));
    }
}

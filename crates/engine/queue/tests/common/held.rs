//! Ownership for a test payload that runs in a queue launcher, including in another cgroup.

use fastgate_queue::machine::procs::{exited_within, pin, same_process, start_of};
use fastgate_queue::store::LaunchRecord;
use rustix::process::{Signal, pidfd_send_signal};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

/// Retain the fixture's own launch record so teardown can retire its slice even
/// if the starter has exited or normal queue recovery has removed the record.
pub(super) struct SliceCleanup {
    path: PathBuf,
    record: Option<LaunchRecord>,
}

impl SliceCleanup {
    pub(super) fn new(path: PathBuf) -> Self {
        Self { path, record: None }
    }

    pub(super) fn read(&self) -> io::Result<Option<LaunchRecord>> {
        match std::fs::read(&self.path) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(super) fn remember(&mut self) {
        self.record = Some(
            self.read()
                .expect("fixture launch record")
                .expect("launch published"),
        );
    }

    pub(super) fn dir(&self) -> Option<&Path> {
        self.record.as_ref()?.slice_dir.as_deref()
    }

    fn retire(&mut self) -> Result<(), String> {
        let record = match self.record.take() {
            Some(record) => Some(record),
            None => self
                .read()
                .map_err(|e| format!("{}: {e}", self.path.display()))?,
        };
        let Some(record) = record else {
            return Ok(());
        };
        let Some(dir) = record.slice_dir.as_deref() else {
            return Ok(());
        };
        if matches!(dir.try_exists(), Ok(false)) {
            return Ok(());
        }
        record.stop_verified_slice();
        if matches!(dir.try_exists(), Ok(false)) {
            Ok(())
        } else {
            Err(format!(
                "the fixture's verified slice did not unlink: {}",
                dir.display()
            ))
        }
    }
}

impl Drop for SliceCleanup {
    fn drop(&mut self) {
        if let Err(why) = self.retire() {
            if std::thread::panicking() {
                eprintln!("{why}");
            } else {
                panic!("{why}");
            }
        }
    }
}

/// The start tick prevents an old readiness record from pinning a recycled PID.
const ANNOUNCE: &str = r#"
for process in "$$" "$PPID"; do
    IFS= read -r stat < "/proc/$process/stat" || exit 5
    read -r -a fields <<< "${stat##*) }"
    printf '%s %s ' "$process" "${fields[19]}" >&0
done
printf '\n' >&0
"#;

/// Publish readiness from the actual payload, then wait for the test's shutdown signal.
pub(super) fn hold_script() -> String {
    format!("{ANNOUNCE}IFS= read -r -t 45 line || :")
}

/// The wrapper may continue only when the test explicitly authorizes it.
#[allow(dead_code)] // Used by the CLI systemd barrier.
pub(super) fn barrier_script() -> String {
    format!("{ANNOUNCE}IFS= read -r -t 45 release && [[ \"$release\" == limit-set ]] || exit 4")
}

pub(super) struct Gate {
    stream: UnixStream,
    proof: Option<Processes>,
}

impl Gate {
    pub(super) fn new() -> (Self, Stdio) {
        let (stream, peer) = UnixStream::pair().expect("fixture control socket");
        let input = Stdio::from(OwnedFd::from(peer));
        (
            Self {
                stream,
                proof: None,
            },
            input,
        )
    }

    /// The peer reports from exec, with both processes still held by the open socket.
    pub(super) fn ready(&mut self) -> &Processes {
        self.ready_from(None)
    }

    #[allow(dead_code)] // The CLI fixtures can wait on the control socket alone.
    pub(super) fn ready_with_starter(&mut self, starter: &mut Child) -> &Processes {
        self.ready_from(Some(starter))
    }

    fn ready_from(&mut self, starter: Option<&mut Child>) -> &Processes {
        let stream = &self.stream;
        self.proof.get_or_insert_with(|| {
            let line = wait_for_readiness(stream, starter).expect("payload readiness");
            let mut ids = line.split_whitespace();
            let mut process = || {
                let pid = ids
                    .next()
                    .expect("fixture pid")
                    .parse()
                    .expect("numeric pid");
                let start = ids
                    .next()
                    .expect("fixture start")
                    .parse()
                    .expect("numeric start");
                let pinned = pin(pid).expect("pin the fixture process");
                assert!(same_process(pid, start), "the fixture process changed");
                (pid, pinned)
            };
            let (payload_pid, payload) = process();
            let (launcher_pid, launcher) = process();
            assert!(ids.next().is_none(), "unexpected readiness: {line:?}");
            Processes {
                payload_pid,
                launcher_pid,
                payload,
                launcher,
            }
        })
    }

    #[allow(dead_code)] // Used by the CLI launch barrier.
    pub(super) fn send(&self, message: &[u8]) {
        (&self.stream)
            .write_all(message)
            .expect("release the launch barrier");
    }

    pub(super) fn release(&self) {
        let _ = self.stream.shutdown(Shutdown::Write);
    }

    pub(super) fn stop(&mut self) {
        self.release();
        if let Some(proof) = self.proof.take() {
            stop(&proof.payload);
            stop(&proof.launcher);
        } else {
            // Before readiness, EOF witnesses closure of the launcher and payload's
            // inherited input. The caller also owns and reaps its direct child.
            let _ = self.stream.set_read_timeout(Some(Duration::from_secs(4)));
            let _ = (&self.stream).take(128).read_to_end(&mut Vec::new());
        }
    }
}

// The fixture record is four integers and a newline. A partial socket read
// can time out or split the row. Keep the bytes and use one deadline.
fn wait_for_readiness(stream: &UnixStream, mut starter: Option<&mut Child>) -> io::Result<String> {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut reader = BufReader::new(stream).take(128);
    let mut line = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the held payload did not report readiness within its fixture budget",
            ));
        }
        stream.set_read_timeout(Some(remaining.min(Duration::from_millis(200))))?;
        match reader.read_until(b'\n', &mut line) {
            Ok(_) if line.ends_with(b"\n") => {
                return String::from_utf8(line).map_err(io::Error::other);
            }
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the control socket closed without a complete readiness record",
                ));
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                if let Some(starter) = starter.as_deref_mut()
                    && let Some(status) = starter.try_wait()?
                    && !status.success()
                {
                    return Err(io::Error::other(format!(
                        "the fixture starter exited {status}"
                    )));
                }
            }
            Err(e) => return Err(e),
        }
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) struct Processes {
    #[allow(dead_code)]
    pub payload_pid: u32,
    #[allow(dead_code)]
    pub launcher_pid: u32,
    pub payload: OwnedFd,
    pub launcher: OwnedFd,
}

impl Processes {
    #[allow(dead_code)] // Only the unwind regressions retain the proof beyond the gate.
    pub(super) fn duplicate(&self) -> Self {
        Self {
            payload_pid: self.payload_pid,
            launcher_pid: self.launcher_pid,
            payload: self.payload.try_clone().expect("payload pidfd"),
            launcher: self.launcher.try_clone().expect("launcher pidfd"),
        }
    }

    #[allow(dead_code)] // The caller's library fixture can kill the payload independently.
    pub(super) fn kill_payload(&self) {
        pidfd_send_signal(&self.payload, Signal::KILL).expect("kill the held payload");
    }

    #[allow(dead_code)] // The CLI crash fixture kills the supervisor before emptying its slice.
    pub(super) fn kill_launcher(&self) {
        pidfd_send_signal(&self.launcher, Signal::KILL).expect("kill the held launcher");
        assert_eq!(
            exited_within(&self.launcher, Duration::from_secs(4)),
            Ok(true)
        );
    }

    pub(super) fn exited(&self) -> bool {
        exited_within(&self.payload, Duration::ZERO) == Ok(true)
            && exited_within(&self.launcher, Duration::ZERO) == Ok(true)
    }
}

fn stop(pid: &OwnedFd) {
    if exited_within(pid, Duration::from_secs(4)) != Ok(true) {
        let _ = pidfd_send_signal(pid, Signal::KILL);
        let _ = exited_within(pid, Duration::from_secs(4));
    }
}

/// The nested connection-claim helper already runs as a Rust test binary.
#[allow(dead_code)] // This payload variant is used by the CLI harness only.
pub(super) fn hold_stdin() {
    let input = io::stdin();
    let parent = rustix::process::getppid().expect("launcher parent");
    let pid = std::process::id();
    let parent = parent.as_raw_nonzero().get() as u32;
    let born = start_of(pid).expect("payload start");
    let launcher_born = start_of(parent).expect("launcher start");
    let msg = format!("{pid} {born} {parent} {launcher_born}\n");
    assert_eq!(
        rustix::io::write(input.as_fd(), msg.as_bytes()),
        Ok(msg.len())
    );
    let mut poll = [rustix::event::PollFd::new(
        &input,
        rustix::event::PollFlags::IN,
    )];
    let limit = rustix::event::Timespec {
        tv_sec: 45,
        tv_nsec: 0,
    };
    let _ = rustix::event::poll(&mut poll, Some(&limit));
}

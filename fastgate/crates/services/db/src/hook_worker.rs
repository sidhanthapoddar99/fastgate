//! Call an existing session-local worker for copy hooks. The worker receives only the bound
//! copy's variables and identifiers. Cleanup may use the original hook after the worker exits.

use crate::control::message::{receive, send};
use fastgate_base::process::boot_id;
use fastgate_diag::{Diagnostic, codes::db as code};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{self, BufReader, Write};
use std::os::unix::{
    fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    net::UnixStream,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

mod deadline;
use deadline::{Bounded, Deadline};

const EXCHANGE_TIME: Duration = Duration::from_secs(120);
const PROBE_TIME: Duration = Duration::from_secs(5);

#[derive(Serialize)]
pub(crate) struct Request<'a> {
    pub phase: &'a str,
    pub arguments: &'a [String],
    pub case: Option<&'a str>,
    pub name: &'a str,
    pub owner_pid: u32,
    pub schemas: &'a [String],
    pub urls: Vec<String>,
    pub environment: &'a BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    ok: bool,
    #[serde(default)]
    timings: BTreeMap<String, u64>,
    error: Option<String>,
}

pub(crate) struct Call {
    pub result: Result<(), Vec<String>>,
    pub finished: bool,
}

/// A run's socket and the expected listener's process incarnation.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct Worker(Identity);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Identity {
    path: PathBuf,
    pid: u32,
    birth: String,
    boot: String,
    socket: (u64, u64),
}

impl Worker {
    /// Authenticate the listener before starting the server. The setup probe sends no request.
    pub(crate) fn ready(path: &Path, pid: u32) -> fastgate_diag::Result<Self> {
        let authenticate = || {
            let identity = Identity {
                path: path.to_owned(),
                pid,
                birth: crate::procs::start_time(pid)?
                    .ok_or_else(|| io::Error::other("the expected worker process has exited"))?,
                boot: boot_id()?.to_owned(),
                socket: socket_id(path)?,
            };
            identity.connect(Deadline::new(PROBE_TIME, None))?;
            Ok(Self(identity))
        };
        authenticate().map_err(|e: io::Error| {
            Diagnostic::error(
                &code::HOOK_FAILED,
                format!(
                    "the fixture worker socket {} could not be authenticated: {e}",
                    path.display()
                ),
            )
            .boxed()
        })
    }

    /// `None` asks cleanup to use the recorded command. A listener that no longer has the
    /// recorded identity gets no request, including during cleanup of an earlier run.
    pub(crate) fn call(
        &self,
        request: &Request<'_>,
        log: &Path,
        secrets: &[&str],
        stop: Option<&AtomicBool>,
    ) -> Option<Call> {
        // The worker's error and timings can echo any secret among the hook's variables too.
        let vars = request.environment.iter();
        let mut secrets = secrets.to_vec();
        secrets.extend(fastgate_base::secret::values(
            vars.map(|(name, value)| (name.as_str(), value.as_str())),
        ));
        secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
        let secrets = &secrets[..];
        let deadline = Deadline::new(EXCHANGE_TIME, stop);
        let stream = match self.0.connect(deadline) {
            Ok(stream) => stream,
            Err(e) if request.phase == "before-drop" && gone(&e) => return None,
            Err(e) => {
                return Some(Call {
                    result: Err(vec![e.to_string()]),
                    finished: true,
                });
            }
        };
        let mut finished = false;
        let result = exchange(
            Bounded { stream, deadline },
            request,
            log,
            secrets,
            &mut finished,
        )
        .map_err(|e| vec![crate::hook::mask(&e.to_string(), secrets)]);
        Some(Call { result, finished })
    }
}

impl Identity {
    fn connect(&self, deadline: Deadline<'_>) -> io::Result<UnixStream> {
        if boot_id()? != self.boot || socket_id(&self.path)? != self.socket {
            return Err(unverified());
        }
        let stream = deadline.connect(&self.path)?;
        let peer = rustix::net::sockopt::socket_peercred(&stream)?;
        if peer.uid != rustix::process::geteuid()
            || peer.pid.as_raw_nonzero().get() as u32 != self.pid
            || crate::procs::start_time(self.pid)?.as_deref() != Some(self.birth.as_str())
            || socket_id(&self.path)? != self.socket
        {
            return Err(unverified());
        }
        Ok(stream)
    }
}

fn socket_id(path: &Path) -> io::Result<(u64, u64)> {
    if !path.is_absolute() {
        return Err(io::Error::other("an absolute socket path is required"));
    }
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.file_type().is_socket() {
        return Err(unverified());
    }
    Ok((metadata.dev(), metadata.ino()))
}

#[derive(Debug)]
struct Unverified;

impl std::fmt::Display for Unverified {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the listener does not match the run's fixture worker")
    }
}

impl std::error::Error for Unverified {}

fn unverified() -> io::Error {
    io::Error::other(Unverified)
}

fn gone(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    ) || e.get_ref().is_some_and(|cause| cause.is::<Unverified>())
}

fn exchange(
    mut stream: Bounded<'_>,
    request: &Request<'_>,
    log: &Path,
    secrets: &[&str],
    finished: &mut bool,
) -> io::Result<()> {
    send(&mut stream, request)?;
    let reply: Reply = receive(&mut BufReader::new(stream))?
        .ok_or_else(|| io::Error::other("fixture worker closed the socket without a reply"))?;
    *finished = true;
    if !reply.ok {
        return Err(io::Error::other(
            reply
                .error
                .unwrap_or_else(|| "fixture worker failed".into()),
        ));
    }
    if !reply.timings.is_empty() {
        let mut output = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(log)?;
        writeln!(
            output,
            "{}",
            crate::hook::mask(
                &serde_json::json!({ "phase": request.phase, "timings": reply.timings })
                    .to_string(),
                secrets,
            )
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn wrong_worker_is_refused_before_sending_a_request() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("hook.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let parent = rustix::process::getppid().unwrap().as_raw_nonzero().get() as u32;
        assert!(Worker::ready(&path, parent).is_err());
        let (mut probe, _) = listener.accept().unwrap();
        probe
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        assert!(io::read_to_string(&mut probe).unwrap().is_empty());
    }

    #[test]
    fn a_replacement_socket_gets_no_copy_request_or_cleanup_credentials() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("hook.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let verified = Worker::ready(&path, std::process::id()).unwrap();
        let saved = serde_json::to_string(&verified).unwrap();
        let worker: Worker = serde_json::from_str(&saved).unwrap();

        std::fs::remove_file(&path).unwrap();
        let replacement = UnixListener::bind(&path).unwrap();
        drop(listener);
        replacement.set_nonblocking(true).unwrap();
        let env = BTreeMap::new();
        let mut request = Request {
            phase: "after-copy",
            arguments: &[],
            case: None,
            name: "dummy-copy",
            owner_pid: std::process::id(),
            schemas: &[],
            urls: vec!["postgresql://dummy:dummy@localhost/dummy".into()],
            environment: &env,
        };
        let log = root.path().join("hook.log");
        assert!(
            worker
                .call(&request, &log, &[], None)
                .unwrap()
                .result
                .is_err()
        );
        request.phase = "before-drop";
        assert!(worker.call(&request, &log, &[], None).is_none());
        assert_eq!(
            replacement.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn fixture_error_and_timing_names_are_redacted() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("hook.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let worker = Worker::ready(&path, std::process::id()).unwrap();
        let runner = std::thread::spawn(move || {
            let (mut probe, _) = listener.accept().unwrap();
            assert!(io::read_to_string(&mut probe).unwrap().is_empty());
            for reply in [
                serde_json::json!({"ok": false, "error": "copy-secret server-secret fixture-sentinel-417"}),
                serde_json::json!({"ok": true, "timings": {"copy-secret": 10}}),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let _: serde_json::Value = receive(&mut BufReader::new(&stream)).unwrap().unwrap();
                send(&mut stream, &reply).unwrap();
            }
        });
        let request = Request {
            phase: "after-copy",
            arguments: &[],
            case: None,
            name: "dummy-copy",
            owner_pid: std::process::id(),
            schemas: &[],
            urls: vec![],
            environment: &BTreeMap::from([(
                "FIXTURE_PASSWORD".to_owned(),
                "fixture-sentinel-417".to_owned(),
            )]),
        };
        let log = root.path().join("hook.log");
        let secrets = ["copy-secret", "server-secret"];
        let errors = worker
            .call(&request, &log, &secrets, None)
            .unwrap()
            .result
            .unwrap_err();
        assert_eq!(errors, ["******** ******** ********"]);
        worker
            .call(&request, &log, &secrets, None)
            .unwrap()
            .result
            .unwrap();
        runner.join().unwrap();
        assert!(
            !std::fs::read_to_string(log)
                .unwrap()
                .contains("copy-secret")
        );
    }
}

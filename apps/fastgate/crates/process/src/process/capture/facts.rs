//! Launch facts sampled from the traced helper while its standard input is still gated.

mod probe;
mod status;

pub(super) use probe::dispatch;
pub(super) use probe::{Probe, Sample};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

/// A measured point in a closed recorded launch. Callers bind the digest to the recipe and
/// verify that the trace did not subsequently change any bound launch attribute.
#[derive(Debug)]
pub struct RecordedLaunchFacts {
    digest: [u8; 32],
    cgroup: PathBuf,
    helper_pid: u32,
    no_new_privileges: bool,
    no_controlling_terminal: bool,
    identity: (u32, u32),
    exact_streaming_payload: Option<PathBuf>,
}

impl RecordedLaunchFacts {
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }

    /// A unified cgroup path from the kernel, rooted at the cgroup mount's root. This is scope
    /// evidence for resource projection, and is deliberately outside the recipe digest.
    pub fn cgroup(&self) -> &Path {
        &self.cgroup
    }

    pub fn no_new_privileges(&self) -> bool {
        self.no_new_privileges
    }

    /// The stopped helper's kernel-reported controlling terminal number was zero.
    pub fn no_controlling_terminal(&self) -> bool {
        self.no_controlling_terminal
    }

    /// Process identity for locating the measured helper's exec boundary in the recording.
    pub fn helper_pid(&self) -> u32 {
        self.helper_pid
    }

    /// The streaming payload image, when the stopped helper's entire argv was verified.
    pub fn exact_streaming_payload(&self) -> Option<&Path> {
        self.exact_streaming_payload.as_deref()
    }

    /// The sampled user and group IDs. Real, effective, saved and filesystem IDs agree.
    pub fn identity(&self) -> (u32, u32) {
        self.identity
    }

    fn capture(task: &Path, helper_pid: u32) -> io::Result<Self> {
        let status = status::Snapshot::read(task)?;
        let identity = status.verify_recorded()?;
        let terminal = tty_number(task)?;
        let no_controlling_terminal = terminal == 0;
        let bound = Fingerprint::read(task, &status, no_controlling_terminal)?;
        let cgroup = cgroup(task)?;
        let again = status::Snapshot::read(task)?;
        if bound != Fingerprint::read(task, &again, no_controlling_terminal)?
            || status.tracer != again.tracer
            || cgroup != self::cgroup(task)?
            || terminal != tty_number(task)?
        {
            return Err(invalid(
                "the traced helper's launch facts changed during the sample",
            ));
        }
        let digest = bound.digest()?;
        Ok(Self {
            digest,
            cgroup,
            helper_pid,
            no_new_privileges: true,
            no_controlling_terminal,
            identity,
            exact_streaming_payload: None,
        })
    }
}

/// Expected stop-point evidence for a closed native recorder in its own session.
pub fn expected_recorded_launch_digest(caught_signals: u64) -> io::Result<[u8; 32]> {
    expected_launch_digest(true, caught_signals)
}

/// Expected stop-point evidence for a streaming recorder in the caller's session.
/// Include the signal handlers dispatch will install before launching the worker.
pub fn expected_streaming_launch_digest(caught_signals: u64) -> io::Result<[u8; 32]> {
    expected_launch_digest(false, caught_signals)
}

fn expected_launch_digest(detached: bool, caught_signals: u64) -> io::Result<[u8; 32]> {
    let task = Path::new("/proc/thread-self");
    let read = || {
        let status = status::Snapshot::read(task)?.expected_recorded(caught_signals)?;
        let no_controlling_terminal = detached || tty_number(task)? == 0;
        let digest = Fingerprint::read(task, &status, no_controlling_terminal)?.digest()?;
        let slack = rustix::thread::current_timer_slack()?;
        Ok::<_, io::Error>((with_recorded_timer_slack(digest, slack), status.tracer))
    };
    let expected = read()?;
    if expected != read()? {
        return Err(invalid("the worker launch facts changed during the sample"));
    }
    Ok(expected.0)
}

/// Gives the stopped-helper sample its inherited timer-slack attribute.
pub fn with_recorded_timer_slack(attributes: [u8; 32], nanos: u64) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"fastgate-recorded-timer-slack-v1\0")
        .chain_update(attributes)
        .chain_update(nanos.to_le_bytes())
        .finalize()
        .into()
}

#[derive(PartialEq, Eq, Serialize)]
struct Fingerprint<'a> {
    status: &'a status::Bound,
    limits: Vec<(&'static str, u64, u64)>,
    personality: u32,
    security: String,
    no_controlling_terminal: bool,
}

impl<'a> Fingerprint<'a> {
    fn digest(&self) -> io::Result<[u8; 32]> {
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        Ok(Sha256::new()
            .chain_update(b"fastgate-recorded-launch-facts-v2\0")
            .chain_update(bytes)
            .finalize()
            .into())
    }

    fn read(
        task: &Path,
        status: &'a status::Snapshot,
        no_controlling_terminal: bool,
    ) -> io::Result<Self> {
        let personality = u32::from_str_radix(bounded(&task.join("personality"), 64)?.trim(), 16)
            .map_err(|_| invalid("unrecognised process personality"))?;
        Ok(Self {
            status: &status.bound,
            limits: limits(&bounded(&task.join("limits"), 4096)?)?,
            personality,
            security: bounded(&task.join("attr/current"), 4096)?,
            no_controlling_terminal,
        })
    }
}

fn tty_number(task: &Path) -> io::Result<i32> {
    let text = bounded(&task.join("stat"), 4096)?;
    let invalid_stat = || invalid("unrecognised process stat controlling terminal field");
    let (pid, comm_and_fields) = text.split_once(" (").ok_or_else(invalid_stat)?;
    pid.parse::<u32>().map_err(|_| invalid_stat())?;
    // The command name can itself contain spaces and closing parentheses. Field 7 is
    // tty_nr, after the state, parent PID, process-group ID and session ID.
    let (_, fields) = comm_and_fields.rsplit_once(") ").ok_or_else(invalid_stat)?;
    let mut fields = fields.split_ascii_whitespace();
    if !fields.next().is_some_and(|state| state.len() == 1)
        || (0..3).any(|_| {
            fields
                .next()
                .and_then(|field| field.parse::<i32>().ok())
                .is_none()
        })
    {
        return Err(invalid_stat());
    }
    fields
        .next()
        .and_then(|field| field.parse().ok())
        .ok_or_else(invalid_stat)
}

fn cgroup(task: &Path) -> io::Result<PathBuf> {
    let text = bounded(&task.join("cgroup"), 4096)?;
    let path = text
        .trim_end_matches('\n')
        .strip_prefix("0::/")
        .filter(|path| !path.contains(['\r', '\n', '\0']))
        .ok_or_else(|| invalid("the traced helper has no unique cgroup v2 membership"))?;
    if !path.is_empty()
        && path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(invalid(
            "the traced helper's cgroup name is not a canonical path",
        ));
    }
    Ok(Path::new("/").join(path))
}

const LIMIT_ROWS: [(&str, Option<&str>); 16] = [
    ("Max cpu time", Some("seconds")),
    ("Max file size", Some("bytes")),
    ("Max data size", Some("bytes")),
    ("Max stack size", Some("bytes")),
    ("Max core file size", Some("bytes")),
    ("Max resident set", Some("bytes")),
    ("Max processes", Some("processes")),
    ("Max open files", Some("files")),
    ("Max locked memory", Some("bytes")),
    ("Max address space", Some("bytes")),
    ("Max file locks", Some("locks")),
    ("Max pending signals", Some("signals")),
    ("Max msgqueue size", Some("bytes")),
    ("Max nice priority", None),
    ("Max realtime priority", None),
    ("Max realtime timeout", Some("us")),
];

fn limits(text: &str) -> io::Result<Vec<(&'static str, u64, u64)>> {
    let mut lines = text.lines();
    if lines.next().is_none_or(|line| {
        line.split_whitespace().collect::<Vec<_>>()
            != ["Limit", "Soft", "Limit", "Hard", "Limit", "Units"]
    }) {
        return Err(invalid("unrecognised process limits header"));
    }
    let read = |value: Option<&str>| match value {
        Some("unlimited") => Ok(u64::MAX),
        Some(value) => value
            .parse()
            .map_err(|_| invalid("unrecognised process limit value")),
        None => Err(invalid("missing process limit value")),
    };
    let mut out = Vec::with_capacity(LIMIT_ROWS.len());
    for (name, unit) in LIMIT_ROWS {
        let line = lines
            .next()
            .and_then(|line| line.strip_prefix(name))
            .filter(|line| line.starts_with(char::is_whitespace))
            .ok_or_else(|| invalid("unrecognised process limit field"))?;
        let mut values = line.split_whitespace();
        out.push((name, read(values.next())?, read(values.next())?));
        if values.next() != unit || values.next().is_some() {
            return Err(invalid("unrecognised process limit units"));
        }
    }
    if lines.next().is_some() {
        return Err(invalid("unrecognised extra process limit field"));
    }
    Ok(out)
}

fn bounded(path: &Path, cap: usize) -> io::Result<String> {
    let mut data = Vec::new();
    File::open(path)?
        .take(cap as u64 + 1)
        .read_to_end(&mut data)?;
    if data.len() > cap {
        return Err(invalid("process launch evidence exceeds its size limit"));
    }
    String::from_utf8(data).map_err(|_| invalid("process launch evidence is not UTF-8"))
}

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

#[cfg(test)]
mod tests;

//! What this computer noted of each kind of fault: how often a run showed it, whether it was
//! reported, and whether the user said no. Every run that shows a fault adds to the count, so runs
//! that end at once can lose one. An answer is never lost: each is a file of its own that is written
//! whole, and no run and no other answer writes it again.

use super::Kind;
use fastgate_base::env::LEASE_ENV;
use fastgate_base::fs::flock::{FileLock, open_private_lock};
use fastgate_base::fs::{atomic, regular};
use fastgate_base::version::parse_semver;
use fastgate_store::{Area, VERSION_FILE};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const SEEN: &str = "faults-seen.json";
const LOCK: &str = "faults-seen.lock";
const MOST_BYTES: usize = 64 << 10;

/// Set in every process that a test of fastgate starts.
const TEST: &str = "FG_TEST_RUNTIME";
/// Lets such a process tell its faults like one of a user.
const TEST_ASKS: &str = "FG_TEST_ASKS";

/// How often a kind was seen. A kind that only another version knows stays in the file.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Counts {
    /// By the word of the kind.
    kinds: BTreeMap<String, Seen>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Seen {
    pub(super) times: u64,
    pub(super) first_ms: u64,
    pub(super) last_ms: u64,
    /// The fastgate that saw it last.
    pub(super) version: Option<String>,
}

/// A report that was sent. What is missing could not be read, and the report still counts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Reported {
    pub(super) at_ms: Option<u64>,
    /// The fastgate that it is about.
    pub(super) version: Option<String>,
    /// The issue on GitHub.
    pub(super) url: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Declined {
    pub(super) at_ms: Option<u64>,
}

/// What is known of one kind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Note {
    pub(super) seen: Seen,
    pub(super) reported: Option<Reported>,
    pub(super) declined: Option<Declined>,
}

/// Where a kind stands with the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    /// This version has no report of it.
    Open,
    Reported,
    /// The user said no.
    Declined,
}

impl Note {
    /// Where it stands for the fastgate `version`. One that was reported for an older version is open
    /// again, because the newer one still shows it.
    pub(super) fn state(&self, version: &str) -> State {
        let holds = |report: &Reported| {
            let of = report.version.as_deref().and_then(parse_semver);
            of.zip(parse_semver(version))
                .is_none_or(|(of, now)| of >= now)
        };
        match (&self.declined, &self.reported) {
            (Some(_), _) => State::Declined,
            (None, Some(report)) if holds(report) => State::Reported,
            _ => State::Open,
        }
    }
}

/// Whether a process like this one tells its user of a fault: not in CI, not in a run inside another
/// one, whose user reads the outer one, and not in a test of fastgate or a build that is none to
/// report about.
pub(super) fn may_tell() -> bool {
    let set = |name: &str| std::env::var_os(name).is_some();
    let tells = match set(TEST) {
        true => set(TEST_ASKS),
        false => crate::version::EMBEDDED,
    };
    tells && !set(LEASE_ENV) && !fastgate_base::starter::in_ci()
}

/// Counts each of `kinds` once more, and says what is known of each, in their order. `None` where the
/// user turned this off or there is no home, and then nothing is counted.
pub(super) fn seen(home: &Path, kinds: &[Kind], now_ms: u64) -> Option<Vec<Note>> {
    let is_home = home.join(VERSION_FILE).is_file();
    if !is_home || !fastgate_workspace::config::asks_to_report(home) {
        return None;
    }
    let seen = counted(home, kinds, now_ms);
    let note = |(kind, seen): (&Kind, Seen)| Note {
        seen,
        reported: answer(&reported_path(home, *kind)),
        declined: answer(&declined_path(home, *kind)),
    };
    Some(kinds.iter().zip(seen).map(note).collect())
}

/// The counts of `kinds` with this time. A count that does not read begins again, and one that cannot
/// be written now, as while another run writes its own, is lost.
fn counted(home: &Path, kinds: &[Kind], now_ms: u64) -> Vec<Seen> {
    // A folder that cannot be made costs the count alone.
    let _ = atomic::create_dir(&Area::Reports.path(home));
    let path = Area::Reports.path(home).join(SEEN);
    let lock = Area::Reports.path(home).join(LOCK);
    let lock = open_private_lock(&lock, "the lock of the noted faults is not a plain file");
    let lock = lock
        .ok()
        .and_then(|file| FileLock::try_exclusive(file).ok());
    let bytes = regular::read(&path, MOST_BYTES).ok().flatten();
    let counts = bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let mut counts: Counts = counts.unwrap_or_default();
    let count = |kind: &Kind| counts.add(*kind, now_ms);
    let seen = kinds.iter().map(count).collect();
    if lock.is_some() {
        let text = serde_json::to_string(&counts).expect("the counts serialize") + "\n";
        // Not flushed, because the run waits for it behind all that the build still has to write.
        let _ = atomic::write_unflushed(&path, text.as_bytes());
    }
    seen
}

impl Counts {
    fn add(&mut self, kind: Kind, now_ms: u64) -> Seen {
        let seen = self.kinds.entry(kind.name().to_owned()).or_default();
        // A clock that was ahead can have noted a first time that is still to come.
        seen.first_ms = match seen.times {
            0 => now_ms,
            _ => seen.first_ms.min(now_ms),
        };
        seen.times = seen.times.saturating_add(1);
        seen.last_ms = now_ms;
        seen.version = Some(crate::version::shown().to_owned());
        seen.clone()
    }
}

/// What the file of an answer says. A file that is there and does not read is an answer too.
fn answer<T: DeserializeOwned + Default>(path: &Path) -> Option<T> {
    match regular::read(path, MOST_BYTES) {
        Ok(bytes) => Some(serde_json::from_slice(&bytes?).unwrap_or_default()),
        Err(_) => Some(T::default()),
    }
}

fn keep(home: &Path, path: &Path, answer: &impl Serialize) -> fastgate_diag::Result<()> {
    let _ = atomic::create_dir(&Area::Reports.path(home))?;
    let text = serde_json::to_string(answer).expect("an answer serializes") + "\n";
    let _ = atomic::write(path, text.as_bytes())?;
    Ok(())
}

/// Remembers the no to `kind`, in every later version too.
pub(crate) fn decline(home: &Path, kind: Kind) -> fastgate_diag::Result<()> {
    let at_ms = Some(fastgate_base::time::now_ms());
    keep(home, &declined_path(home, kind), &Declined { at_ms })
}

/// Takes the no to `kind` back. Says whether there was one.
pub(crate) fn undo(home: &Path, kind: Kind) -> fastgate_diag::Result<bool> {
    let path = declined_path(home, kind);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => {
            let why = format!("{} could not be removed: {error}", path.display());
            Err(fastgate_diag::Diagnostic::error(&fastgate_diag::codes::home::HOME_IO, why).boxed())
        }
    }
}

/// Remembers that this version's report about `kind` is the issue at `url`.
pub(crate) fn sent(home: &Path, kind: Kind, url: &str) -> fastgate_diag::Result<()> {
    let report = Reported {
        at_ms: Some(fastgate_base::time::now_ms()),
        version: Some(crate::version::shown().to_owned()),
        url: Some(url.to_owned()),
    };
    keep(home, &reported_path(home, kind), &report)
}

fn reported_path(home: &Path, kind: Kind) -> PathBuf {
    let name = format!("fault-{}-reported.json", kind.name());
    Area::Reports.path(home).join(name)
}

fn declined_path(home: &Path, kind: Kind) -> PathBuf {
    let name = format!("fault-{}-declined.json", kind.name());
    Area::Reports.path(home).join(name)
}

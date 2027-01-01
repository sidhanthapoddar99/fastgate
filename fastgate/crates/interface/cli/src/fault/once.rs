//! When a fault may be asked about: once in a version for each kind, once a day for all of them
//! together, and never again after a no. The home keeps what was asked in one small file.

use super::Kind;
use fastgate_base::env::LEASE_ENV;
use fastgate_base::fs::flock::{FileLock, open_private_lock};
use fastgate_base::fs::{atomic, regular};
use fastgate_store::{Area, VERSION_FILE};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};

const RECORD: &str = "questions.json";
const LOCK: &str = "questions.lock";
const MOST_BYTES: usize = 64 << 10;

/// The shortest time between two questions on one computer.
const BETWEEN_MS: u64 = 24 * 60 * 60 * 1000;

/// Set in every process that a test of fastgate starts.
const TEST: &str = "FG_TEST_RUNTIME";
/// Lets such a process ask like one of a user.
const TEST_ASKS: &str = "FG_TEST_ASKS";

/// What was asked on this computer.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    /// When the last question was printed.
    asked_ms: Option<u64>,
    /// By the word of the kind. A kind that only another version knows stays in it.
    kinds: BTreeMap<String, Answer>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Answer {
    /// The fastgate that asked last, or whose report was sent.
    version: Option<String>,
    declined: bool,
}

/// Whether anybody can answer a question of this process: not in CI, not in a run inside another
/// one, whose user reads the outer one, and not in a test of fastgate or a build that is none to
/// report about.
pub(super) fn may_ask() -> bool {
    let set = |name: &str| std::env::var_os(name).is_some();
    let asks = match set(TEST) {
        true => set(TEST_ASKS),
        false => crate::version::EMBEDDED,
    };
    asks && !set(LEASE_ENV) && !fastgate_base::starter::in_ci()
}

/// The first of `kinds` that may be asked about now, noted as asked. `None` too when the note could
/// not be kept, because the same question would come back with the next run.
pub(super) fn first_to_ask(
    home: &Path,
    kinds: impl Iterator<Item = Kind>,
    now_ms: u64,
) -> Option<Kind> {
    let mut kinds = kinds.peekable();
    kinds.peek()?;
    if !home.join(VERSION_FILE).is_file() {
        return None;
    }
    // Another run that holds the lock asks in this moment.
    let _lock = FileLock::try_exclusive(lock(home).ok()?).ok()?;
    let mut record = Record::read(home)?;
    let version = crate::version::shown();
    let kind = record.first_due(kinds, version, now_ms)?;
    if !fastgate_workspace::config::asks_to_report(home) {
        return None;
    }
    record.asked_ms = Some(now_ms);
    record.answer(kind).version = Some(version.to_owned());
    // Not flushed, because the run waits for it behind all that the build still has to write.
    atomic::write_unflushed(&path(home), record.text().as_bytes()).ok()?;
    Some(kind)
}

/// Remembers the no to `kind` for good.
pub(crate) fn decline(home: &Path, kind: Kind) -> fastgate_diag::Result<()> {
    change(home, |record| record.answer(kind).declined = true)
}

/// A report about `kind` was sent, so this version does not ask about it any more.
pub(crate) fn sent(home: &Path, kind: Kind) -> fastgate_diag::Result<()> {
    let version = crate::version::shown().to_owned();
    change(home, |record| record.answer(kind).version = Some(version))
}

/// A record that does not read is replaced, because the user's answer counts more than it.
fn change(home: &Path, change: impl FnOnce(&mut Record)) -> fastgate_diag::Result<()> {
    let _ = atomic::create_dir(&Area::Reports.path(home))?;
    let held = lock(home).and_then(FileLock::exclusive);
    let _lock = held.map_err(|error| {
        let why = format!("the questions of this computer could not be locked: {error}");
        fastgate_diag::Diagnostic::error(&fastgate_diag::codes::home::HOME_IO, why).boxed()
    })?;
    let mut record = Record::read(home).unwrap_or_default();
    change(&mut record);
    let _ = atomic::write(&path(home), record.text().as_bytes())?;
    Ok(())
}

fn lock(home: &Path) -> std::io::Result<File> {
    let path = Area::Reports.path(home).join(LOCK);
    open_private_lock(&path, "the lock of the questions is not a plain file")
}

impl Record {
    /// `None` when it does not read, because it may hold a no.
    fn read(home: &Path) -> Option<Self> {
        match regular::read(&path(home), MOST_BYTES).ok()? {
            Some(bytes) => serde_json::from_slice(&bytes).ok(),
            None => Some(Self::default()),
        }
    }

    fn text(&self) -> String {
        serde_json::to_string(self).expect("the questions serialize") + "\n"
    }

    fn answer(&mut self, kind: Kind) -> &mut Answer {
        self.kinds.entry(kind.name().to_owned()).or_default()
    }

    /// A time far ahead comes from a clock that was wrong, so it counts as long ago.
    fn first_due(
        &self,
        mut kinds: impl Iterator<Item = Kind>,
        version: &str,
        now_ms: u64,
    ) -> Option<Kind> {
        let asked = self.asked_ms;
        if asked.is_some_and(|asked| now_ms.abs_diff(asked) < BETWEEN_MS) {
            return None;
        }
        kinds.find(|kind| {
            let answer = self.kinds.get(kind.name());
            answer.is_none_or(|a| !a.declined && a.version.as_deref() != Some(version))
        })
    }
}

fn path(home: &Path) -> PathBuf {
    Area::Reports.path(home).join(RECORD)
}

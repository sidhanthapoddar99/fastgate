//! Pass records. The key of a pass holds its inputs, so a record does not list them.

use crate::input::InputStamp;
use crate::maintenance::automatic::PASS;
use crate::maintenance::{self, ORDINARY, target_marker};
use crate::{Unkeyable, key::feed};
use fastgate_base::fs::regular;
use fastgate_base::hex;
use fastgate_store::{Area, CacheShare, Home, ProjectId, entry_dir};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

mod binaries;
mod case_names;
mod doubt;
mod hints;
mod lookup;
mod recipe;
mod sealed;
mod steady_names;
mod verdict;
mod verdict_notes;

pub use binaries::BinaryStamp;
pub use case_names::CaseNames;
pub use doubt::Distrust;
#[cfg(target_os = "linux")]
pub(crate) use doubt::remembered;
pub use lookup::{BoundLookup, Lookup};
pub use recipe::text_digest;
pub use verdict::{
    Cases, KeyedInputs, KeyedRun, SharedParts, VerdictKey, VerdictPass, VerdictScope, of_the_system,
};
pub use verdict_notes::{ChangedEnvironment, VerdictDiff, VerdictNote, VerdictState};
pub use verdict_notes::{
    PreparationChange, PreparationOutcome, Unverified, compiled, counted, ignored,
};

const MAX_ENTRY: usize = 16 << 20;
const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

pub struct Results {
    folder: PathBuf,
    keys: fastgate_store::CaseKeys,
}

/// The target, and its disable marker, under which one attempt began.
pub struct Attempt {
    target: String,
    marker: PathBuf,
}

/// Serializable [`Attempt`] for coordinator-to-worker handoff inside one run.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptHandoff {
    target: String,
    marker: PathBuf,
}

impl Attempt {
    pub fn to_handoff(&self) -> AttemptHandoff {
        AttemptHandoff {
            target: self.target.clone(),
            marker: self.marker.clone(),
        }
    }

    pub fn from_handoff(handoff: AttemptHandoff, results: &Results) -> Option<Self> {
        let attempt = Self {
            target: handoff.target,
            marker: handoff.marker,
        };
        attempt.check_store(results).ok()?;
        Some(attempt)
    }

    fn check_store(&self, results: &Results) -> Result<(), Unkeyable> {
        if self.marker.parent() == Some(results.folder.as_path()) {
            Ok(())
        } else {
            Err(Unkeyable::new(
                "the attempt belongs to a different results cache".into(),
            ))
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    selector: String,
    run_id: String,
    saved: SystemTime,
    /// What the run made or read beside its key's inputs, which must still match.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    artifacts: Vec<InputStamp>,
    counts: PassCounts,
    /// The checkout that made it. A record of an older version names none.
    #[serde(default)]
    checkout: String,
    /// The checkout this pass is bound to, when its build read a file outside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    artifact_checkout: Option<String>,
    verdict: VerdictEvidence,
}

#[derive(Deserialize, Serialize)]
struct VerdictEvidence {
    target: String,
    cases: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    steady: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    names: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    left_over: Vec<usize>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub struct PassCounts {
    pub passed: std::num::NonZeroUsize,
    pub skipped: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SampleRate(u16);

impl SampleRate {
    /// One run in a hundred checks one of its passes.
    pub const DEFAULT: Self = Self(100);

    /// Every matching pass runs fresh to verify it.
    pub const ALWAYS: Self = Self(10_000);

    /// No matching pass is drawn, for a test that counts exactly which targets are reused.
    pub const NEVER: Self = Self(0);

    /// The place of the one pass among `matches` that a run checks, or `None` when it checks none.
    pub fn draw(self, matches: usize) -> Option<usize> {
        if matches == 0 || !self.choose() {
            return None;
        }
        let mut seed = [0; 8];
        getrandom::fill(&mut seed).ok()?;
        Some((u64::from_ne_bytes(seed) % matches as u64) as usize)
    }

    fn choose(self) -> bool {
        self.sample().unwrap_or(true)
    }

    /// Draw an independent sample, or report failure to obtain random bytes.
    pub fn sample(self) -> io::Result<bool> {
        match self.0 {
            0 => Ok(false),
            10_000 => Ok(true),
            rate => {
                // u64 avoids meaningful modulo bias at the precision of this setting.
                let mut seed = [0; 8];
                getrandom::fill(&mut seed).map_err(io::Error::other)?;
                Ok(u64::from_ne_bytes(seed) % 10_000 < u64::from(rate))
            }
        }
    }
}

impl Results {
    pub(crate) fn existing_folder(home: &Home, project: &ProjectId) -> Result<PathBuf, Unkeyable> {
        let cache = home.path(Area::Cache);
        let project_dir = cache.join(project.folder_name());
        let share = project_dir.join(CacheShare::Results.name());
        let folder = share.join(ORDINARY);
        if [&cache, &project_dir, &share, &folder]
            .into_iter()
            .any(|path| !std::fs::symlink_metadata(path).is_ok_and(|entry| entry.is_dir()))
        {
            return Err(unavailable(io::Error::other(
                "the ordinary results directory is absent",
            )));
        }
        let claim = format!("{project}\n");
        let name = project_dir.join(fastgate_store::PROJECT_ID_FILE);
        if regular::read(&name, claim.len())
            .map_err(unavailable)?
            .as_deref()
            != Some(claim.as_bytes())
        {
            return Err(unavailable(io::Error::other(
                "the ordinary results project claim differs",
            )));
        }
        Ok(folder)
    }

    pub fn open_read_only(home: &Home, project: &ProjectId) -> Result<Self, Unkeyable> {
        let folder = Self::existing_folder(home, project)?;
        let keys = home
            .existing_case_keys()
            .map_err(unavailable)?
            .ok_or_else(|| unavailable(io::Error::other("the results key is absent")))?;
        Ok(Self { folder, keys })
    }

    /// Whether any pass of `project` is stored, so that a first run hashes nothing to look for one.
    pub fn holds_a_pass(home: &Home, project: &ProjectId) -> bool {
        let folder = Self::open_read_only(home, project).map(|results| results.folder);
        let entries = folder
            .ok()
            .and_then(|folder| std::fs::read_dir(folder).ok());
        entries
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().starts_with(PASS))
    }

    fn open_writable(home: &Home, project: &ProjectId) -> Result<Self, Unkeyable> {
        let (directory, _) = home
            .cache_dir(CacheShare::Results, project)
            .map_err(unavailable)?;
        let folder = directory.join(ORDINARY);
        let _ = entry_dir(&folder).map_err(unavailable)?;
        Ok(Self {
            folder,
            keys: home.case_keys().map_err(unavailable)?,
        })
    }

    /// The folder of the passes, which also holds the index of each checkout.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// One marker for all workers and all later runs in this checkout.
    pub fn first_watch_notice(&self, root: &Path) -> bool {
        let file = self
            .folder
            .join(format!("watch-notice-{}", checkout_id(root)));
        if file.exists() {
            return false;
        }
        match std::fs::File::create_new(file) {
            Ok(_) => true,
            Err(e) => e.kind() != io::ErrorKind::AlreadyExists,
        }
    }

    fn receipt(&self, selector: &str) -> Option<Receipt> {
        let receipt = read::<Receipt>(&self.entry(selector)).hint();
        receipt.filter(|receipt| receipt.fresh_for(selector))
    }

    fn entry(&self, selector: &str) -> PathBuf {
        // The selector is always generated by this instance.
        self.folder.join(format!(
            "{PASS}{}.json",
            hex::encode(Sha256::digest(selector.as_bytes()))
        ))
    }

    fn disabled(&self, target: &str) -> PathBuf {
        target_marker(&self.folder, target)
    }

    /// Where a note that one checkout keeps for itself lives. A note cannot supply a pass.
    fn memo_path(&self, root: &Path, selector: &str) -> PathBuf {
        self.folder
            .join(format!("stat-{}.json", Self::memo_id(root, selector)))
    }

    fn memo_id(root: &Path, selector: &str) -> String {
        let mut hash = Sha256::new();
        feed(&mut hash, b"selector", selector.as_bytes());
        feed(
            &mut hash,
            b"physical checkout",
            root.as_os_str().as_encoded_bytes(),
        );
        hex::encode(hash.finalize())
    }
}

impl Receipt {
    fn fresh_for(&self, selector: &str) -> bool {
        self.selector == selector
            && SystemTime::now()
                .duration_since(self.saved)
                .is_ok_and(|age| age <= MAX_AGE)
    }
}

fn checkout_id(root: &Path) -> String {
    hex::encode(Sha256::digest(root.as_os_str().as_encoded_bytes()))
}

fn publish(path: &Path, receipt: Receipt) -> Result<(), Unkeyable> {
    let data = serde_json::to_vec(&receipt).map_err(unavailable)?;
    if data.len() > MAX_ENTRY {
        return Err(Unkeyable::new(
            "the record of the pass exceeded the entry limit".into(),
        ));
    }
    maintenance::automatic::write(path, &sealed::seal(&data)).map_err(unavailable)
}

/// Keeps a hint or a note beside the passes, sealed like them. One too long to read again is not
/// written.
fn write_ordinary(path: &Path, data: &[u8]) -> io::Result<()> {
    if data.len() > MAX_ENTRY {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    maintenance::write_ordinary(path, &sealed::seal(data))
}

/// What a file of the store says. A file that is not there and one that cannot be read are two
/// answers, so a caller has to say what each of them means to it.
enum Stored<T> {
    Nothing,
    Kept(T),
    /// Damaged, too long, or of another shape.
    Unreadable,
}

impl<T> Stored<T> {
    /// For a file that only saves work or explains, which costs no answer when it is lost.
    fn hint(self) -> Option<T> {
        match self {
            Self::Kept(kept) => Some(kept),
            Self::Nothing | Self::Unreadable => None,
        }
    }
}

fn read<T: DeserializeOwned>(path: &Path) -> Stored<T> {
    let bytes = match regular::read(path, sealed::HEAD + MAX_ENTRY) {
        Ok(None) => return Stored::Nothing,
        Ok(Some(bytes)) => bytes,
        Err(_) => return Stored::Unreadable,
    };
    let kept = sealed::open(&bytes).and_then(|data| serde_json::from_slice(data).ok());
    kept.map_or(Stored::Unreadable, Stored::Kept)
}

fn unavailable(_: impl std::fmt::Debug) -> Unkeyable {
    Unkeyable::new("the results cache is unavailable".into())
}

#[cfg(test)]
mod tests;

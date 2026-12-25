//! The store of a project's passes, and what lies beside them: the keys, the notes, the hints. Only
//! [`passes`] reads and writes a pass itself.

use crate::maintenance::{self, ORDINARY};
use crate::{Unkeyable, key::feed};
use fastgate_base::fs::regular;
use fastgate_base::hex;
use fastgate_store::{Area, CacheShare, Home, ProjectId, entry_dir};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    io,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, SystemTime},
};

mod agreed;
mod binaries;
mod case_names;
mod hints;
mod passes;
mod recipe;
mod sealed;
mod steady_names;
mod verdict;
mod verdict_notes;

pub use agreed::Agreed;
pub use binaries::BinaryStamp;
pub use case_names::CaseNames;
#[cfg(target_os = "linux")]
pub(crate) use passes::remembered;
pub use passes::{
    Aged, Block, BoundLookup, Distrust, Lookup, NotStored, Outlives, PassKeys, Passes, Why, Within,
};
pub(crate) use passes::{clean_marks, only_copy};
pub use recipe::text_digest;
pub(crate) use verdict::input_role;
pub use verdict::{
    Cases, KeyedInputs, KeyedRun, SharedParts, VerdictKey, VerdictPass, VerdictScope, of_the_system,
};
pub use verdict_notes::{ChangedEnvironment, Told, VerdictDiff, VerdictNote, VerdictState};
pub use verdict_notes::{
    PreparationChange, PreparationOutcome, Unverified, compared, compiled, counted, ignored,
};

const MAX_ENTRY: usize = 16 << 20;
const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Whether a result from `saved` may still answer. One from the future is from a clock that moved.
pub(crate) fn may_answer(saved: SystemTime) -> bool {
    let age = SystemTime::now().duration_since(saved);
    age.is_ok_and(|age| age <= MAX_AGE)
}

pub struct Results {
    folder: PathBuf,
    pub(crate) keys: fastgate_store::CaseKeys,
    /// Whether it was opened to be written. A plan only looks.
    writable: bool,
    /// The era that lasted when it was opened.
    opened: Option<String>,
    /// Whether a new file can be made in it, and whether the blocks that killed runs left are marks
    /// by now, each asked once.
    takes_blocks: OnceLock<bool>,
    settled: OnceLock<()>,
}

/// The target, its disable marker, and the era of the store, under which one attempt began.
pub struct Attempt {
    target: String,
    marker: PathBuf,
    /// `None` when the store had no room for one.
    era: Option<String>,
    /// The pass that its look read, which alone the end of the look may take.
    found: Option<passes::Made>,
}

/// Serializable [`Attempt`] for coordinator-to-worker handoff inside one run.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptHandoff {
    target: String,
    marker: PathBuf,
    era: Option<String>,
}

impl Attempt {
    pub fn to_handoff(&self) -> AttemptHandoff {
        AttemptHandoff {
            target: self.target.clone(),
            marker: self.marker.clone(),
            era: self.era.clone(),
        }
    }

    pub fn from_handoff(handoff: AttemptHandoff, results: &Results) -> Option<Self> {
        let attempt = Self {
            target: handoff.target,
            marker: handoff.marker,
            era: handoff.era,
            // The look that found a pass ends in its own process.
            found: None,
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
        Ok(Self::at(folder, keys, false))
    }

    fn open_writable(home: &Home, project: &ProjectId) -> Result<Self, Unkeyable> {
        let (directory, _) = home
            .cache_dir(CacheShare::Results, project)
            .map_err(unavailable)?;
        let folder = directory.join(ORDINARY);
        let _ = entry_dir(&folder).map_err(unavailable)?;
        Self::make_folders(&folder);
        let mut store = Self::at(folder, home.case_keys().map_err(unavailable)?, true);
        store.opened = store.begin_era();
        Ok(store)
    }

    fn at(folder: PathBuf, keys: fastgate_store::CaseKeys, writable: bool) -> Self {
        Self {
            folder,
            keys,
            writable,
            opened: None,
            takes_blocks: OnceLock::new(),
            settled: OnceLock::new(),
        }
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

    /// What the checkout at `root` wrote down for itself as `name`. A lost record costs work and
    /// never an answer.
    pub fn record<T: DeserializeOwned>(&self, root: &Path, name: &str) -> Option<T> {
        read(&self.memo_path(root, name)).hint()
    }

    /// Writes down `record` as `name` for the checkout at `root`.
    pub fn keep_record<T: serde::Serialize>(
        &self,
        root: &Path,
        name: &str,
        record: &T,
    ) -> io::Result<()> {
        write_ordinary(&self.memo_path(root, name), &serde_json::to_vec(record)?)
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

fn checkout_id(root: &Path) -> String {
    hex::encode(Sha256::digest(root.as_os_str().as_encoded_bytes()))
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
pub(crate) mod tests;

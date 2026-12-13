//! Pass records with their declared input fingerprints.

use crate::input::InputStamp;
use crate::maintenance::{self, LockMode, ORDINARY, target_marker, with_ordinary};
use crate::{Unkeyable, key::feed};
use fastgate_base::fs::{atomic, regular};
use fastgate_base::hex;
use fastgate_store::{Area, CacheShare, Home, ProjectId, entry_dir};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

mod binaries;
mod lookup;
mod recipe;
mod sealed;
mod stat_memo;
mod verdict;
mod verdict_notes;

pub use binaries::BinaryStamp;
pub use lookup::{BoundLookup, Lookup};
pub use verdict::{KeyedRun, VerdictKey, VerdictPass, VerdictScope};
pub use verdict_notes::{ChangedEnvironment, VerdictDiff, VerdictNote, VerdictState};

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

impl Attempt {
    fn check_store(&self, results: &Results) -> Result<(), Unkeyable> {
        if self.marker.parent() == Some(results.folder.as_path()) {
            Ok(())
        } else {
            Err(Unkeyable(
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
    inputs: Vec<InputStamp>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    artifacts: Vec<InputStamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    counts: Option<PassCounts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    artifact_checkout: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    coverage: Option<Coverage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verdict: Option<VerdictEvidence>,
}

struct PassEvidence {
    artifacts: Vec<InputStamp>,
    counts: Option<PassCounts>,
    verdict: Option<VerdictEvidence>,
}

#[derive(Deserialize, Serialize)]
struct VerdictEvidence {
    target: String,
    cases: String,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub struct PassCounts {
    pub passed: std::num::NonZeroUsize,
    pub skipped: usize,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub struct Coverage {
    pub files: usize,
    pub checked: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SampleRate(u16);

impl SampleRate {
    pub const DEFAULT: Self = Self(25);

    /// Every matching pass runs fresh to verify it.
    pub const ALWAYS: Self = Self(10_000);

    /// No matching pass is drawn, for a test that counts exactly which targets are reused.
    pub const NEVER: Self = Self(0);

    pub fn for_declared(self) -> Self {
        Self(self.0.saturating_mul(4).min(10_000))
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
    fn open_read_only(home: &Home, project: &ProjectId) -> Result<Self, Unkeyable> {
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
        let keys = home
            .existing_case_keys()
            .map_err(unavailable)?
            .ok_or_else(|| unavailable(io::Error::other("the results key is absent")))?;
        Ok(Self { folder, keys })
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

    fn receipt(&self, selector: &str) -> Option<Receipt> {
        read::<Receipt>(&self.entry(selector)).filter(|receipt| receipt.fresh_for(selector))
    }

    fn write_pass(
        &self,
        root: &Path,
        attempt: &Attempt,
        selector: &str,
        run_id: &str,
        inputs: Vec<InputStamp>,
        evidence: PassEvidence,
    ) -> Result<(), Unkeyable> {
        attempt.check_store(self)?;
        if inputs.is_empty() {
            return Err(Unkeyable("the declared input set was empty".into()));
        }
        let physical = fastgate_base::path::canonical(root).map_err(unavailable)?;
        let relative = |inputs: Vec<InputStamp>| -> Vec<InputStamp> {
            inputs
                .into_iter()
                .map(|input| input.relative_to(root).relative_to(&physical))
                .collect()
        };
        let PassEvidence {
            artifacts,
            counts,
            verdict,
        } = evidence;
        let inputs = relative(inputs);
        let artifacts = relative(artifacts);
        let artifact_checkout = artifacts
            .iter()
            .any(|stamp| {
                let (path, kind) = stamp.key();
                (kind == crate::input::InputKind::FileBytes || kind.is_compiled())
                    && path.is_absolute()
            })
            .then(|| checkout_id(&physical));
        with_ordinary(&self.entry(selector), LockMode::Shared, |path| {
            let marker =
                path.with_file_name(attempt.marker.file_name().expect("target marker name"));
            if lookup::disabled(&marker) {
                return Err(Unkeyable("the target's results cache is disabled".into()));
            }
            publish(
                path,
                Receipt {
                    selector: selector.into(),
                    run_id: run_id.into(),
                    saved: SystemTime::now().max(UNIX_EPOCH),
                    inputs,
                    artifacts,
                    counts,
                    artifact_checkout,
                    coverage: None,
                    verdict,
                },
            )
        })
        .map_err(unavailable)?
    }

    fn entry(&self, selector: &str) -> PathBuf {
        // The selector is always generated by this instance.
        self.folder.join(format!(
            "pass-{}.json",
            hex::encode(Sha256::digest(selector.as_bytes()))
        ))
    }

    fn disabled(&self, target: &str) -> PathBuf {
        target_marker(&self.folder, target)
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
        return Err(Unkeyable(
            "the observed inputs exceeded the entry limit".into(),
        ));
    }
    atomic::write_unflushed(path, &sealed::seal(&data)).map_err(unavailable)
}

/// Keeps a hint or a note beside the passes, sealed like them.
fn write_ordinary(path: &Path, data: &[u8]) -> io::Result<()> {
    maintenance::write_ordinary(path, &sealed::seal(data))
}

fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = regular::read(path, sealed::HEAD + MAX_ENTRY).ok()??;
    serde_json::from_slice(sealed::open(&bytes)?).ok()
}

fn unavailable(_: impl std::fmt::Debug) -> Unkeyable {
    Unkeyable("the results cache is unavailable".into())
}

#[cfg(test)]
mod tests;

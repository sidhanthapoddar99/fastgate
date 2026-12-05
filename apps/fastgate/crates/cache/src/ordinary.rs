//! Pass records with their declared input fingerprints.

#[cfg(target_os = "linux")]
use crate::engine::{engine_digest, engine_digest_read_only};
use crate::input::InputStamp;
use crate::maintenance::{
    LockMode, ORDINARY, record_disable_locked, reset_generation, target_marker, with_ordinary,
    write_ordinary,
};
use crate::{Unkeyable, key::feed};
use fastgate_store::{Area, CacheShare, Home, ProjectId, atomic, entry_dir, regular};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

mod lookup;
mod native;
mod recipe;
mod stat_memo;
mod verdict;
mod verdict_notes;

pub use lookup::{BoundLookup, Lookup};
use lookup::{Refusal, enabled_generation};
pub use native::{NativeEvidence, NativePass, ResetToken};
pub use verdict::{VerdictKey, VerdictPass, VerdictScope};
pub use verdict_notes::{VerdictNote, VerdictState};

#[cfg(not(target_os = "linux"))]
fn engine_digest(_: &Home) -> io::Result<[u8; 32]> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "the running executable cannot be pinned on this platform",
    ))
}

#[cfg(not(target_os = "linux"))]
use engine_digest as engine_digest_read_only;

const MAX_ENTRY: usize = 16 << 20;
const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

pub struct Results {
    folder: PathBuf,
    engine: [u8; 32],
    keys: fastgate_store::CaseKeys,
    /// Whether a look-up keeps the stat memo it learned. A caller that credits without running
    /// opens the store with this off, so its hit writes nothing.
    memo_writes: bool,
    // Decides which inputs are old enough to keep a stat memo; a test sets a later time
    // instead of waiting for its files to age.
    #[cfg(test)]
    clock: fn() -> SystemTime,
}

/// The target and reset generation under which one native attempt began.
pub struct Attempt {
    target: String,
    marker: PathBuf,
    reset: Option<Vec<u8>>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reset: Option<Vec<u8>>,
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

#[derive(Default)]
struct PassEvidence {
    artifacts: Vec<InputStamp>,
    counts: Option<PassCounts>,
    coverage: Option<Coverage>,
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

    pub fn from_basis_points(value: u16) -> Option<Self> {
        (value <= 10_000).then_some(Self(value))
    }

    pub fn for_declared(self) -> Self {
        Self(self.0.saturating_mul(4).min(10_000))
    }

    pub fn at_least(self, minimum: Self) -> Self {
        Self(self.0.max(minimum.0))
    }

    pub fn is_disabled(self) -> bool {
        self.0 == 0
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
    pub fn open(home: &Home, project: &ProjectId) -> Result<Self, Unkeyable> {
        Self::open_with(home, project, engine_digest, true)
    }

    /// Open the store for a caller that credits without running, so that its hit writes nothing
    /// under the home: it keeps neither the digest of fastgate's own executable nor a stat memo. A
    /// look-up then hashes again what those memos would have spared.
    pub fn open_without_writes(home: &Home, project: &ProjectId) -> Result<Self, Unkeyable> {
        Self::open_read_only(home, project, engine_digest_read_only)
    }

    fn open_read_only(
        home: &Home,
        project: &ProjectId,
        engine: fn(&Home) -> io::Result<[u8; 32]>,
    ) -> Result<Self, Unkeyable> {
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
        Ok(Self {
            folder,
            engine: engine(home).map_err(unavailable)?,
            keys,
            memo_writes: false,
            #[cfg(test)]
            clock: SystemTime::now,
        })
    }

    fn open_with(
        home: &Home,
        project: &ProjectId,
        engine: fn(&Home) -> io::Result<[u8; 32]>,
        memo_writes: bool,
    ) -> Result<Self, Unkeyable> {
        let (directory, _) = home
            .cache_dir(CacheShare::Results, project)
            .map_err(unavailable)?;
        let folder = directory.join(ORDINARY);
        let _ = entry_dir(&folder).map_err(unavailable)?;
        Ok(Self {
            folder,
            engine: engine(home).map_err(unavailable)?,
            keys: home.case_keys().map_err(unavailable)?,
            memo_writes,
            #[cfg(test)]
            clock: SystemTime::now,
        })
    }

    /// The recipe and all environment values are private. Only their authenticated digest is stored.
    pub fn selector(
        &self,
        root: &Path,
        project_path: &str,
        target: &str,
        recipe: impl IntoIterator<Item = impl AsRef<OsStr>>,
        environment: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> String {
        let mut hash = Sha256::new();
        feed(
            &mut hash,
            b"platform target",
            env!("FASTGATE_CACHE_TARGET").as_bytes(),
        );
        feed(&mut hash, b"engine", &self.engine);
        feed(&mut hash, b"project path", project_path.as_bytes());
        feed(&mut hash, b"target", target.as_bytes());
        for value in recipe {
            recipe::value(&mut hash, b"argument", value.as_ref(), root);
        }
        let mut environment: Vec<_> = environment.into_iter().collect();
        environment.sort_unstable();
        for (name, value) in environment {
            feed(&mut hash, b"env name", name.as_encoded_bytes());
            recipe::value(&mut hash, b"env value", &value, root);
        }
        hex(&self.keys.for_result(&hash.finalize().into()))
    }

    #[cfg(not(test))]
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }

    #[cfg(test)]
    fn now(&self) -> SystemTime {
        (self.clock)()
    }

    fn receipt(&self, selector: &str) -> Option<Receipt> {
        read::<Receipt>(&self.entry(selector)).filter(|receipt| receipt.fresh_for(selector))
    }

    pub fn begin(&self, target: &str) -> Result<Attempt, Unkeyable> {
        let marker = self.disabled(target);
        let reset =
            with_ordinary(&marker, LockMode::TryShared, generation).map_err(unavailable)??;
        Ok(Attempt {
            target: target.into(),
            marker,
            reset,
        })
    }

    pub fn remember(
        &self,
        root: &Path,
        attempt: &Attempt,
        selector: &str,
        run_id: &str,
        inputs: Vec<InputStamp>,
    ) -> Result<(), Unkeyable> {
        self.write_pass(
            root,
            attempt,
            selector,
            run_id,
            inputs,
            PassEvidence::default(),
        )
    }

    pub fn remember_run(
        &self,
        root: &Path,
        attempt: &Attempt,
        selector: &str,
        run_id: &str,
        inputs: Vec<InputStamp>,
        evidence: (Vec<InputStamp>, PassCounts),
    ) -> Result<(), Unkeyable> {
        let (artifacts, counts) = evidence;
        self.write_pass(
            root,
            attempt,
            selector,
            run_id,
            inputs,
            PassEvidence {
                artifacts,
                counts: Some(counts),
                ..PassEvidence::default()
            },
        )
    }

    pub fn pass_counts(&self, selector: &str, origin: &str) -> Option<PassCounts> {
        let receipt = self.receipt(selector)?;
        (receipt.run_id == origin)
            .then_some(receipt.counts)
            .flatten()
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
        let physical = root.canonicalize().map_err(unavailable)?;
        let relative = |inputs: Vec<InputStamp>| -> Vec<InputStamp> {
            inputs
                .into_iter()
                .map(|input| input.relative_to(root).relative_to(&physical))
                .collect()
        };
        let PassEvidence {
            artifacts,
            counts,
            coverage,
            verdict,
        } = evidence;
        let inputs = relative(inputs);
        let artifacts = relative(artifacts);
        let artifact_checkout = artifacts
            .iter()
            .any(|stamp| {
                let (path, kind) = stamp.key();
                kind == crate::input::InputKind::FileBytes && path.is_absolute()
            })
            .then(|| checkout_id(&physical));
        with_ordinary(&self.entry(selector), LockMode::Shared, |path| {
            let marker =
                path.with_file_name(attempt.marker.file_name().expect("target marker name"));
            if generation(&marker)? != attempt.reset {
                return Err(Unkeyable(
                    "the target's cache was reset during the attempt".into(),
                ));
            }
            publish(
                path,
                Receipt {
                    selector: selector.into(),
                    run_id: run_id.into(),
                    saved: SystemTime::now().max(UNIX_EPOCH),
                    reset: attempt.reset.clone(),
                    inputs,
                    artifacts,
                    counts,
                    artifact_checkout,
                    coverage,
                    verdict,
                },
            )
        })
        .map_err(unavailable)?
    }

    /// Returns false when a reset superseded the sample.
    pub fn disable(&self, attempt: &Attempt, reason: &str) -> Result<bool, Unkeyable> {
        attempt.check_store(self)?;
        with_ordinary(&attempt.marker, LockMode::Exclusive, |marker| {
            if reset_generation(marker)? != attempt.reset {
                return Ok(false);
            }
            record_disable_locked(marker, Some(&attempt.target), reason)?;
            Ok(true)
        })
        .and_then(|result| result)
        .map_err(unavailable)
    }

    fn entry(&self, selector: &str) -> PathBuf {
        // The selector is always generated by this instance.
        self.folder.join(format!(
            "pass-{}.json",
            hex(&Sha256::digest(selector.as_bytes()))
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
    hex(&Sha256::digest(root.as_os_str().as_encoded_bytes()))
}

fn generation(marker: &Path) -> Result<Option<Vec<u8>>, Unkeyable> {
    enabled_generation(marker).map_err(|why| match why {
        Refusal::Disabled => Unkeyable("the target's results cache is disabled".into()),
        Refusal::Miss(why) => Unkeyable(why.into()),
    })
}

fn publish(path: &Path, receipt: Receipt) -> Result<(), Unkeyable> {
    let data = serde_json::to_vec(&receipt).map_err(unavailable)?;
    if data.len() > MAX_ENTRY {
        return Err(Unkeyable(
            "the observed inputs exceeded the entry limit".into(),
        ));
    }
    let _ = atomic::write(path, &data).map_err(unavailable)?;
    Ok(())
}

fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&regular::read(path, MAX_ENTRY).ok()??).ok()
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unavailable(_: impl std::fmt::Debug) -> Unkeyable {
    Unkeyable("the results cache is unavailable".into())
}

#[cfg(test)]
mod tests;

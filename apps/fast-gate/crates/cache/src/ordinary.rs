//! Passes from ordinary guarded execution. A recipe selects one prior observation set.

use crate::maintenance::{
    ORDINARY, record_disable, reset_generation, target_marker, with_ordinary, write_ordinary,
};
use crate::{Unkeyable, engine_digest, key::feed};
use fast_gate_home::{CacheShare, Home, ProjectId, atomic, entry_dir, regular};
use fast_gate_observe::{
    ordinary::{InputStamp, refresh_inputs_at},
    probe,
};
use rustix::fs::FlockOperation;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

mod native;
mod recipe;
mod stat_memo;
mod trace_history;

pub use native::{NativeEvidence, NativePass, ResetToken};
pub(crate) use trace_history::legacy_trace_lock;
pub use trace_history::{TraceDecision, TraceHistory, TraceObservation};

const MAX_ENTRY: usize = 16 << 20;
const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

pub struct Results {
    folder: PathBuf,
    engine: [u8; 32],
    keys: fast_gate_home::CaseKeys,
    // Decides which inputs are old enough to keep a stat memo; a test sets a later time
    // instead of waiting for its files to age.
    #[cfg(test)]
    clock: fn() -> SystemTime,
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
}

#[derive(Default)]
struct PassEvidence {
    artifacts: Vec<InputStamp>,
    counts: Option<PassCounts>,
    native: Option<NativeEvidence>,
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

pub enum Lookup<T = String> {
    Miss(&'static str),
    Hit(T),
    Sample(T),
    Disabled,
}

enum Refusal {
    Miss(&'static str),
    Disabled,
}

impl Refusal {
    fn lookup<T>(self) -> Lookup<T> {
        match self {
            Self::Miss(why) => Lookup::Miss(why),
            Self::Disabled => Lookup::Disabled,
        }
    }
}

#[derive(Clone, Copy)]
pub struct SampleRate(u16);

impl SampleRate {
    pub const DEFAULT: Self = Self(25);

    pub fn from_basis_points(value: u16) -> Option<Self> {
        (value <= 10_000).then_some(Self(value))
    }

    pub fn for_declared(self) -> Self {
        Self(self.0.saturating_mul(4).min(10_000))
    }

    fn choose(self) -> bool {
        self.sample().unwrap_or(false)
    }

    /// Draw an independent sample, or report failure to obtain random bytes.
    pub fn sample(self) -> io::Result<bool> {
        match self.0 {
            0 => Ok(false),
            10_000 => Ok(true),
            rate => {
                // u64 avoids meaningful modulo bias at the precision of this setting.
                let mut seed = [0; 8];
                File::open("/dev/urandom")?.read_exact(&mut seed)?;
                Ok(u64::from_ne_bytes(seed) % 10_000 < u64::from(rate))
            }
        }
    }
}

impl Results {
    pub fn open(home: &Home, project: &ProjectId) -> Result<Self, Unkeyable> {
        let (directory, _) = home
            .cache_dir(CacheShare::Results, project)
            .map_err(unavailable)?;
        let folder = directory.join(ORDINARY);
        let _ = entry_dir(&folder).map_err(unavailable)?;
        Ok(Self {
            folder,
            engine: engine_digest(home).map_err(unavailable)?,
            keys: home.case_keys().map_err(unavailable)?,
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

    pub fn lookup(&self, root: &Path, target: &str, selector: &str, sample: SampleRate) -> Lookup {
        let until = Instant::now() + Duration::from_millis(650);
        self.lookup_verified(root, target, selector, sample, |saved| {
            let mut inputs = self.with_memo(root, selector, saved);
            let checkout = root.to_owned();
            let now = self.now();
            let check = probe::within(until, move || {
                refresh_inputs_at(&checkout, &mut inputs, until, now)
                    .map(|changed| (changed, inputs))
            });
            if let Ok(Some((changed, inputs))) = check {
                if changed {
                    self.keep_memo(root, selector, &inputs);
                }
                true
            } else {
                false
            }
        })
    }

    pub fn lookup_declared(
        &self,
        root: &Path,
        target: &str,
        selector: &str,
        sample: SampleRate,
        current: &[InputStamp],
    ) -> Lookup {
        self.lookup_verified(root, target, selector, sample.for_declared(), |saved| {
            if saved != current {
                return false;
            }
            let prior = self.with_memo(root, selector, saved);
            self.refresh_memo(root, selector, &prior, current);
            true
        })
    }

    fn lookup_verified(
        &self,
        root: &Path,
        target: &str,
        selector: &str,
        sample: SampleRate,
        verify: impl FnOnce(Vec<InputStamp>) -> bool,
    ) -> Lookup {
        if !matches!(regular::open(&self.disabled(target)), Ok(None)) {
            return Lookup::Disabled;
        }
        let Some(receipt) = self.receipt(selector) else {
            return Lookup::Miss("no previous pass for this command, tools and environment");
        };
        let receipt = match self.verify_receipt(root, target, receipt, verify) {
            Ok(receipt) => receipt,
            Err(why) => return why.lookup(),
        };
        if sample.choose() {
            Lookup::Sample(receipt.run_id)
        } else {
            Lookup::Hit(receipt.run_id)
        }
    }

    fn verify_receipt(
        &self,
        root: &Path,
        target: &str,
        mut receipt: Receipt,
        verify: impl FnOnce(Vec<InputStamp>) -> bool,
    ) -> Result<Receipt, Refusal> {
        if receipt.artifact_checkout.as_ref().is_some_and(|producer| {
            root.canonicalize()
                .ok()
                .is_none_or(|root| checkout_id(&root) != *producer)
        }) || !artifact_inputs_match(root, std::mem::take(&mut receipt.artifacts))
            || !verify(std::mem::take(&mut receipt.inputs))
        {
            return Err(Refusal::Miss(
                "a recorded input changed or could not be rechecked",
            ));
        }
        if self.generation(target)? != receipt.reset {
            return Err(Refusal::Miss(
                "the previous pass predates re-enabling this target",
            ));
        }
        Ok(receipt)
    }

    fn generation(&self, target: &str) -> Result<Option<Vec<u8>>, Refusal> {
        with_ordinary(
            &self.disabled(target),
            FlockOperation::NonBlockingLockShared,
            enabled_generation,
        )
        .map_err(|_| Refusal::Miss("the target's cache state could not be locked"))?
    }

    pub fn trace_incomplete(&self, selector: &str) -> bool {
        matches!(regular::open(&self.trace_gap(selector)), Ok(Some(_)))
    }

    pub fn remember_trace_gap(&self, selector: &str) -> Result<(), Unkeyable> {
        write_ordinary(&self.trace_gap(selector), b"the trace was incomplete\n")
            .map_err(unavailable)?;
        Ok(())
    }

    fn trace_gap(&self, selector: &str) -> PathBuf {
        self.folder.join(format!(
            "trace-gap-{}",
            hex(&Sha256::digest(selector.as_bytes()))
        ))
    }

    fn receipt(&self, selector: &str) -> Option<Receipt> {
        read::<Receipt>(&self.entry(selector)).filter(|receipt| receipt.fresh_for(selector))
    }

    pub fn remember(
        &self,
        root: &Path,
        target: &str,
        selector: &str,
        run_id: &str,
        inputs: Vec<InputStamp>,
    ) -> Result<(), Unkeyable> {
        self.write_pass(
            root,
            target,
            selector,
            run_id,
            inputs,
            PassEvidence::default(),
        )
    }

    pub fn remember_run(
        &self,
        root: &Path,
        target: &str,
        selector: &str,
        run_id: &str,
        inputs: Vec<InputStamp>,
        evidence: (Vec<InputStamp>, PassCounts),
    ) -> Result<(), Unkeyable> {
        let (artifacts, counts) = evidence;
        self.write_pass(
            root,
            target,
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
        target: &str,
        selector: &str,
        run_id: &str,
        inputs: Vec<InputStamp>,
        evidence: PassEvidence,
    ) -> Result<(), Unkeyable> {
        if inputs.is_empty() {
            return Err(Unkeyable("the trace contained no inputs".into()));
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
            native,
        } = evidence;
        let inputs = relative(inputs);
        let artifacts = relative(artifacts);
        let artifact_checkout = artifacts
            .iter()
            .any(|stamp| {
                let (path, kind) = stamp.key();
                kind == fast_gate_observe::InputKind::FileBytes && path.is_absolute()
            })
            .then(|| checkout_id(&physical));
        let marker = self.disabled(target);
        with_ordinary(&self.entry(selector), FlockOperation::LockShared, |path| {
            let marker = path.with_file_name(marker.file_name().expect("target marker name"));
            let reset = enabled_generation(&marker).map_err(|why| match why {
                Refusal::Disabled => Unkeyable("the target's results cache is disabled".into()),
                _ => Unkeyable("the target's reset record could not be read".into()),
            })?;
            if native
                .as_ref()
                .is_some_and(|evidence| evidence.reset.0 != reset)
            {
                return Err(Unkeyable(
                    "the target was re-enabled before the typecheck pass was saved".into(),
                ));
            }
            publish(
                path,
                Receipt {
                    selector: selector.into(),
                    run_id: run_id.into(),
                    saved: SystemTime::now().max(UNIX_EPOCH),
                    reset,
                    inputs,
                    artifacts,
                    counts,
                    artifact_checkout,
                    coverage: native.map(|evidence| evidence.coverage),
                },
            )
        })
        .map_err(unavailable)?
    }

    pub fn disable(&self, target: &str, reason: &str) -> Result<(), Unkeyable> {
        record_disable(&self.disabled(target), Some(target), reason).map_err(unavailable)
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

fn artifact_inputs_match(root: &Path, artifacts: Vec<InputStamp>) -> bool {
    if artifacts.is_empty() {
        return true;
    }
    let root = root.to_owned();
    let until = Instant::now() + Duration::from_secs(2);
    probe::within(until, move || {
        fast_gate_observe::ordinary::inputs_match(&root, &artifacts, until)
    })
    .unwrap_or(false)
}

fn enabled_generation(marker: &Path) -> Result<Option<Vec<u8>>, Refusal> {
    if !matches!(regular::open(marker), Ok(None)) {
        return Err(Refusal::Disabled);
    }
    reset_generation(marker)
        .map_err(|_| Refusal::Miss("the target's reset record could not be read"))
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

//! Passes from ordinary guarded execution. A recipe selects one prior observation set.

use crate::{Unkeyable, engine_digest, key::feed};
use fast_gate_home::{CacheShare, Home, ProjectId, atomic, entry_dir, regular};
use fast_gate_observe::{
    ordinary::{InputStamp, refresh_inputs_at},
    probe,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

mod recipe;
mod stat_memo;
mod trace_history;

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
    inputs: Vec<InputStamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    coverage: Option<Coverage>,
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
        let folder = directory.join("ordinary-v2");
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
        self.lookup_verified(
            target,
            selector,
            sample,
            |saved| {
                let mut inputs = self.with_memo(root, selector, saved.to_vec());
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
            },
            |receipt| Some(receipt.run_id.clone()),
        )
    }

    pub fn lookup_declared(
        &self,
        root: &Path,
        target: &str,
        selector: &str,
        sample: SampleRate,
        current: &[InputStamp],
    ) -> Lookup {
        self.lookup_declared_with(root, target, selector, sample, current, |receipt| {
            Some(receipt.run_id.clone())
        })
    }

    pub fn lookup_native(
        &self,
        root: &Path,
        target: &str,
        selector: &str,
        sample: SampleRate,
        current: &[InputStamp],
    ) -> Lookup<(String, Coverage)> {
        self.lookup_declared_with(root, target, selector, sample, current, |receipt| {
            let coverage = receipt.coverage?;
            (coverage.checked > 0 && coverage.checked <= coverage.files)
                .then(|| (receipt.run_id.clone(), coverage))
        })
    }

    fn lookup_declared_with<T>(
        &self,
        root: &Path,
        target: &str,
        selector: &str,
        sample: SampleRate,
        current: &[InputStamp],
        credit: impl FnOnce(&Receipt) -> Option<T>,
    ) -> Lookup<T> {
        self.lookup_verified(
            target,
            selector,
            sample.for_declared(),
            |saved| {
                if saved != current {
                    return false;
                }
                let prior = self.with_memo(root, selector, saved.to_vec());
                if prior
                    .iter()
                    .zip(current)
                    .any(|(left, right)| !left.same_revision(right))
                {
                    self.keep_memo(root, selector, current);
                }
                true
            },
            credit,
        )
    }

    fn lookup_verified<T>(
        &self,
        target: &str,
        selector: &str,
        sample: SampleRate,
        verify: impl FnOnce(&[InputStamp]) -> bool,
        credit: impl FnOnce(&Receipt) -> Option<T>,
    ) -> Lookup<T> {
        if !self.enabled(target) {
            return Lookup::Disabled;
        }
        let Some(receipt) = self.receipt(selector) else {
            return Lookup::Miss("no previous pass for this command, tools and environment");
        };
        if !verify(&receipt.inputs) {
            return Lookup::Miss("a recorded input changed or could not be rechecked");
        }
        let Some(credit) = credit(&receipt) else {
            return Lookup::Miss("the previous pass did not record coverage for this check");
        };
        match sample.sample() {
            Ok(true) => Lookup::Sample(credit),
            Ok(false) => Lookup::Hit(credit),
            Err(_) => Lookup::Miss("the cache sampler could not be read"),
        }
    }

    pub fn trace_incomplete(&self, selector: &str) -> bool {
        matches!(regular::open(&self.trace_gap(selector)), Ok(Some(_)))
    }

    pub fn remember_trace_gap(&self, selector: &str) -> Result<(), Unkeyable> {
        let _ = atomic::write(&self.trace_gap(selector), b"the trace was incomplete\n")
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
        let receipt: Receipt = read(&self.entry(selector))?;
        let age = SystemTime::now().duration_since(receipt.saved).ok()?;
        (age <= MAX_AGE && receipt.selector == selector).then_some(receipt)
    }

    pub fn remember(
        &self,
        root: &Path,
        target: &str,
        selector: &str,
        run_id: &str,
        inputs: Vec<InputStamp>,
    ) -> Result<(), Unkeyable> {
        self.remember_with(root, target, selector, run_id, inputs, None)
    }

    pub fn remember_native(
        &self,
        root: &Path,
        target: &str,
        selector: &str,
        run_id: &str,
        inputs: Vec<InputStamp>,
        coverage: Coverage,
    ) -> Result<(), Unkeyable> {
        self.remember_with(root, target, selector, run_id, inputs, Some(coverage))
    }

    #[allow(clippy::too_many_arguments)]
    fn remember_with(
        &self,
        root: &Path,
        target: &str,
        selector: &str,
        run_id: &str,
        inputs: Vec<InputStamp>,
        coverage: Option<Coverage>,
    ) -> Result<(), Unkeyable> {
        if !self.enabled(target) {
            return Err(Unkeyable("the target's results cache is disabled".into()));
        }
        if inputs.is_empty() {
            return Err(Unkeyable("the trace contained no inputs".into()));
        }
        let physical = root.canonicalize().map_err(unavailable)?;
        let inputs = inputs
            .into_iter()
            .map(|input| input.relative_to(root).relative_to(&physical))
            .collect();
        let data = serde_json::to_vec(&Receipt {
            selector: selector.into(),
            run_id: run_id.into(),
            saved: SystemTime::now().max(UNIX_EPOCH),
            inputs,
            coverage,
        })
        .map_err(unavailable)?;
        if data.len() > MAX_ENTRY {
            return Err(Unkeyable(
                "the observed inputs exceeded the entry limit".into(),
            ));
        }
        let _ = atomic::write(&self.entry(selector), &data).map_err(unavailable)?;
        Ok(())
    }

    pub fn disable(&self, target: &str) -> Result<(), Unkeyable> {
        let written = atomic::write(&self.disabled(target), b"sampled verdict disagreed\n")
            .map_err(unavailable)?;
        match written {
            atomic::Written::Durable => Ok(()),
            atomic::Written::DurabilityUnknown(why) => Err(unavailable(why)),
        }
    }

    pub fn enabled(&self, target: &str) -> bool {
        matches!(regular::open(&self.disabled(target)), Ok(None))
    }

    fn entry(&self, selector: &str) -> PathBuf {
        // The selector is always generated by this instance.
        self.folder.join(format!(
            "pass-{}.json",
            hex(&Sha256::digest(selector.as_bytes()))
        ))
    }

    fn disabled(&self, target: &str) -> PathBuf {
        let name = hex(&Sha256::digest(target.as_bytes()));
        self.folder.join(format!("disabled-{name}"))
    }
}

fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&regular::read(path, MAX_ENTRY).ok()??).ok()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unavailable(_: impl std::fmt::Debug) -> Unkeyable {
    Unkeyable("the results cache is unavailable".into())
}

#[cfg(test)]
mod tests;

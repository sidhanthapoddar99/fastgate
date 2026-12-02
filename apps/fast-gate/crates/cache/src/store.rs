#[cfg(test)]
mod authorization;
mod clock;
pub(crate) mod disk;
#[cfg(test)]
pub(crate) mod held;

use crate::key::{Key, Snapshot, feed};
use crate::{Input, Observation, Unkeyable, evidence};
pub(crate) use clock::LaunchClock;
pub use clock::NativePolicy;
use fast_gate_home::{CacheShare, CaseKeys, Home, ProjectId, Store};
use fast_gate_observe::{Evidence, RunIdentity, probe};
use fast_gate_queue::lanes::DirectoryProjection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::os::unix::fs::MetadataExt;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const MAX_RECEIPT: usize = 4096;
const MAX_INPUT_HINT: usize = 256 * 1024;

pub struct Cache {
    directory: Arc<disk::Results>,
    home: Home,
    project: ProjectId,
    home_identity: HomeIdentity,
    domain: [u8; 32],
    keys: CaseKeys,
}

/// Durable before exec. An interrupted or unprovable refusal is never cleared by Drop.
pub(crate) struct ResultAttempt {
    directory: Arc<disk::Results>,
    family: String,
    pending: rustix::fd::OwnedFd,
    domain: [u8; 32],
}

impl ResultAttempt {
    pub(crate) fn clear(self, deadline: Instant) -> Result<(), Unkeyable> {
        conflict_io(deadline, move || {
            self.directory.clear_attempt(&self.family, &self.pending)
        })
    }

    pub(crate) fn refuse(
        self,
        failure: VerifiedFailure,
        deadline: Instant,
    ) -> Result<(), Unkeyable> {
        if failure.domain != Some(self.domain) {
            return Err(Unkeyable(
                "the verified failure belongs to another cache".into(),
            ));
        }
        conflict_io(deadline, move || {
            // The family covers a first trace that extends its key with a new input kind.
            // Keep the pending marker until both receipts have been flushed.
            self.directory.mark_failure(&self.family)?;
            self.directory.mark_failure(&failure.key.hex())?;
            self.directory.clear_attempt(&self.family, &self.pending)
        })
    }
}

fn conflict_io<T: Send + 'static>(
    deadline: Instant,
    operation: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, Unkeyable> {
    probe::within(deadline, operation)
        .and_then(|answer| answer)
        .map_err(|_| Unkeyable("the result's conflict evidence could not be proved".into()))
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct HomeIdentity(u64, u64);

impl HomeIdentity {
    fn get(home: &Home) -> Result<Self, Unkeyable> {
        let stat = std::fs::symlink_metadata(home.root())
            .ok()
            .filter(|stat| stat.is_dir())
            .ok_or_else(|| Unkeyable("the cache home could not be identified".into()))?;
        Ok(Self(stat.dev(), stat.ino()))
    }

    fn domain(&self, project: &ProjectId, keys: &CaseKeys) -> [u8; 32] {
        let mut hash = Sha256::new();
        feed(
            &mut hash,
            b"cache project domain",
            project.as_str().as_bytes(),
        );
        feed(&mut hash, b"home device", &self.0.to_le_bytes());
        feed(&mut hash, b"home inode", &self.1.to_le_bytes());
        keys.for_result(&hash.finalize().into())
    }
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pass {
    pub run_id: String,
    pub passed_at_unix: u64,
    #[serde(default)]
    pub wall_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    clock: Option<LaunchClock>,
}

impl Pass {
    pub(crate) fn fresh_for(&self, policy: NativePolicy, now: SystemTime) -> bool {
        self.clock
            .as_ref()
            .is_some_and(|clock| clock.accepts(policy) && clock.is_fresh(now))
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum Lookup {
    Hit(Pass),
    Miss(&'static str),
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    key: String,
    domain: [u8; 32],
    pass: Pass,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct InputHint {
    selector: Key,
    created: u64,
    paths: BTreeSet<Input>,
}

/// The supervisor can publish this only after the exact sealed command and its trace retire.
///
/// ```compile_fail
/// let _ = serde_json::from_str::<fast_gate_cache::Candidate>("{}");
/// ```
#[derive(Debug)]
pub struct Candidate {
    key: Key,
    run_id: String,
    wall_ms: u64,
    domain: Option<[u8; 32]>,
    inputs: Option<(Key, BTreeSet<Input>)>,
    clock: Option<LaunchClock>,
}

impl Candidate {
    /// The caller obtains the expected identity from its full passing verdict.
    #[cfg(test)]
    pub fn stage(
        before: Snapshot,
        after: Snapshot,
        run: &RunIdentity,
        recording: &Evidence,
        wall_ms: u64,
    ) -> Result<Self, Unkeyable> {
        Self::stage_in(&before, &after, run, recording, None, wall_ms, true)
    }

    pub(crate) fn stage_in(
        before: &Snapshot,
        after: &Snapshot,
        run: &RunIdentity,
        recording: &Evidence,
        entered_projection: Option<DirectoryProjection>,
        wall_ms: u64,
        passed: bool,
    ) -> Result<Self, Unkeyable> {
        let projection = before
            .directory_projection
            .filter(|proof| Some(*proof) == entered_projection);
        let observed = evidence::observed(run, recording, projection, passed)?;
        if !before
            .binding
            .as_ref()
            .is_some_and(|binding| recording.protected_root() == Some(binding.root))
        {
            return Err(Unkeyable(
                "the recording does not bind the prepared view".into(),
            ));
        }
        Self::from_snapshot(before, after, run, &observed, wall_ms)
    }

    #[cfg(test)]
    pub(crate) fn stage_checked(
        before: Snapshot,
        after: Snapshot,
        run: &RunIdentity,
        observations: &[Observation],
    ) -> Result<Self, Unkeyable> {
        Self::from_snapshot(&before, &after, run, observations, 0)
    }

    fn from_snapshot(
        before: &Snapshot,
        after: &Snapshot,
        run: &RunIdentity,
        observations: &[Observation],
        wall_ms: u64,
    ) -> Result<Self, Unkeyable> {
        let key = before.prove(after, run, observations)?;
        if !valid_run_id(&run.run_id) {
            return Err(Unkeyable("the passing run has an invalid identity".into()));
        }
        Ok(Self {
            key,
            run_id: run.run_id.clone(),
            wall_ms,
            domain: None,
            inputs: None,
            clock: None,
        })
    }

    pub fn wall_ms(&self) -> u64 {
        self.wall_ms
    }

    pub(crate) fn bind(mut self, cache: &Cache) -> Self {
        self.domain = Some(cache.domain);
        self
    }

    pub(crate) fn with_clock(mut self, clock: LaunchClock) -> Self {
        self.clock = Some(clock);
        self
    }

    pub(crate) fn into_failure(self) -> VerifiedFailure {
        VerifiedFailure {
            key: self.key,
            domain: self.domain,
        }
    }

    pub(crate) fn remember(mut self, selector: Key, inputs: BTreeSet<Input>) -> Self {
        self.inputs = Some((selector, inputs));
        self
    }
}

/// The same strong key was proven for one cleanly retired failure.
pub struct VerifiedFailure {
    key: Key,
    domain: Option<[u8; 32]>,
}

impl Cache {
    pub fn open(home: &Home, project: &ProjectId) -> Result<Self, Unkeyable> {
        let home_identity = HomeIdentity::get(home)?;
        let keys = home
            .case_keys()
            .map_err(|_| Unkeyable("the cache home's key could not be opened".into()))?;
        let domain = home_identity.domain(project, &keys);
        let (path, _) = home
            .cache_dir(CacheShare::Results, project)
            .map_err(|_| Unkeyable("the project results store could not be opened".into()))?;
        let directory = disk::Results::pin(&path)
            .map_err(|_| Unkeyable("the project results store could not be pinned".into()))?;
        Ok(Self {
            directory: Arc::new(directory),
            home: home.clone(),
            project: project.clone(),
            home_identity,
            domain,
            keys,
        })
    }

    pub(crate) fn project(&self) -> &ProjectId {
        &self.project
    }

    pub(crate) fn keys(&self) -> &CaseKeys {
        &self.keys
    }

    pub(crate) fn domain(&self) -> &[u8; 32] {
        &self.domain
    }

    fn recheck_home(&self) -> Result<(), Unkeyable> {
        if HomeIdentity::get(&self.home)? != self.home_identity {
            return Err(Unkeyable("the cache home changed".into()));
        }
        Ok(())
    }

    pub fn find(&self, key: &Key, now: SystemTime) -> Lookup {
        self.find_before(key, now, probe::deadline(None))
            .unwrap_or(Lookup::Miss("the passing result could not be read"))
    }

    pub(crate) fn find_before(
        &self,
        key: &Key,
        now: SystemTime,
        deadline: Instant,
    ) -> Result<Lookup, Unkeyable> {
        let key = key.hex();
        let found = self.read_before(key.clone(), MAX_RECEIPT, deadline)?;
        if self.refuses_key(&key, deadline)? {
            return Ok(Lookup::Miss("this result key recorded a failure"));
        }
        Ok(self.verify_receipt(&key, found, now))
    }

    pub(crate) fn authorize_before<T: Eq>(
        &self,
        keys: (&Key, Option<String>),
        pass: Pass,
        policy: NativePolicy,
        deadline: Instant,
        live: impl FnMut() -> Result<T, Unkeyable> + Send + 'static,
    ) -> Result<Lookup, Unkeyable> {
        self.authorize_at(keys, pass, policy, deadline, live, SystemTime::now)
    }

    fn authorize_at<T: Eq>(
        &self,
        (key, family): (&Key, Option<String>),
        pass: Pass,
        policy: NativePolicy,
        deadline: Instant,
        mut live: impl FnMut() -> Result<T, Unkeyable> + Send + 'static,
        wall: impl FnOnce() -> SystemTime + Send + 'static,
    ) -> Result<Lookup, Unkeyable> {
        let key = key.hex();
        let directory = Arc::clone(&self.directory);
        probe::within(deadline, move || {
            let fault = |_| Unkeyable("the result key could not be locked and checked".into());
            let family = family
                .map(|key| directory.lock_key(&key))
                .transpose()
                .map_err(fault)?;
            if let Some(lock) = &family
                && directory.refuses_attempt(lock).map_err(fault)?
            {
                return Ok(Lookup::Miss("this execution family is in refusal"));
            }
            let lock = directory.lock_key(&key).map_err(fault)?;
            if lock.failed().map_err(fault)? {
                return Ok(Lookup::Miss("this result key recorded a failure"));
            }
            let before = live()?;
            probe::remaining(deadline).map_err(fault)?;
            if !pass.fresh_for(policy, wall()) {
                return Ok(Lookup::Miss("the clock fact expired or was not recorded"));
            }
            if before != live()? {
                return Err(Unkeyable(
                    "the live inputs changed during hit authorization".into(),
                ));
            }
            if !pass.fresh_for(policy, SystemTime::now()) {
                return Ok(Lookup::Miss("the clock fact expired or was not recorded"));
            }
            probe::remaining(deadline).map_err(fault)?;
            Ok(Lookup::Hit(pass))
        })
        .map_err(|_| Unkeyable("the hit could not be authorized before the deadline".into()))?
    }

    pub(crate) fn reserve_attempt(
        &self,
        family: String,
        deadline: Instant,
    ) -> Result<ResultAttempt, Unkeyable> {
        let directory = Arc::clone(&self.directory);
        let domain = self.domain;
        conflict_io(deadline, move || {
            let pending = directory.reserve_attempt(&family)?;
            Ok(ResultAttempt {
                directory,
                family,
                pending,
                domain,
            })
        })
    }

    fn refuses_key(&self, key: &str, deadline: Instant) -> Result<bool, Unkeyable> {
        let directory = Arc::clone(&self.directory);
        let key = key.to_owned();
        probe::within(deadline, move || directory.failed(&key))
            .and_then(|result| result)
            .map_err(|_| Unkeyable("the result key's failure history could not be checked".into()))
    }

    pub fn record_failure(&self, failure: VerifiedFailure) -> Result<(), Unkeyable> {
        self.recheck_home()?;
        if failure.domain != Some(self.domain) {
            return Err(Unkeyable(
                "the failure belongs to another project or cache home".into(),
            ));
        }
        self.directory
            .mark_failure(&failure.key.hex())
            .map_err(|_| Unkeyable("the result key's failure history could not be saved".into()))
    }

    fn verify_receipt(
        &self,
        key: &str,
        found: Option<(String, Vec<u8>)>,
        now: SystemTime,
    ) -> Lookup {
        let Some((file, bytes)) = found else {
            return Lookup::Miss("no passing result for these inputs");
        };
        let Ok(receipt) = serde_json::from_slice::<Receipt>(&bytes) else {
            return Lookup::Miss("the passing result is malformed");
        };
        if receipt.key != key
            || receipt.domain != self.domain
            || !valid_run_id(&receipt.pass.run_id)
            || disk::name(receipt.pass.passed_at_unix, &bytes) != file
        {
            return Lookup::Miss("the passing result has the wrong identity");
        }
        let Some(when) = UNIX_EPOCH.checked_add(Duration::from_secs(receipt.pass.passed_at_unix))
        else {
            return Lookup::Miss("the passing result has an invalid date");
        };
        match now.duration_since(when) {
            Ok(age) if age >= MAX_AGE => Lookup::Miss("the passing result expired"),
            Ok(_) if receipt.pass.wall_ms.is_none() => {
                Lookup::Miss("the passing result has no measured wall time")
            }
            Ok(_)
                if receipt
                    .pass
                    .clock
                    .as_ref()
                    .is_some_and(|clock| !clock.is_fresh(now)) =>
            {
                Lookup::Miss("the clock fact expired")
            }
            Ok(_) => Lookup::Hit(receipt.pass),
            Err(_) => Lookup::Miss("the passing result is dated in the future"),
        }
    }

    pub(crate) fn suggested_inputs(
        &self,
        selector: &Key,
        deadline: Instant,
    ) -> Result<Option<BTreeSet<Input>>, Unkeyable> {
        let key = format!("inputs-{}", selector.hex());
        let found = self.read_before(key, MAX_INPUT_HINT, deadline)?;
        let Some((file, bytes)) = found else {
            return Ok(None);
        };
        let hint: InputHint = serde_json::from_slice(&bytes)
            .map_err(|_| Unkeyable("the prior input set is malformed".into()))?;
        if &hint.selector != selector || disk::name(hint.created, &bytes) != file {
            return Err(Unkeyable(
                "the prior input set has the wrong identity".into(),
            ));
        }
        Ok(Some(hint.paths))
    }

    fn read_before(
        &self,
        key: String,
        limit: usize,
        deadline: Instant,
    ) -> Result<Option<(String, Vec<u8>)>, Unkeyable> {
        let directory = Arc::clone(&self.directory);
        let home = self.home.clone();
        let identity = self.home_identity;
        #[cfg(test)]
        let before_read = (limit == MAX_RECEIPT).then(held::take);
        probe::within(deadline, move || {
            #[cfg(test)]
            if let Some(before_read) = before_read {
                before_read();
            }
            if HomeIdentity::get(&home)? != identity {
                return Err(Unkeyable("the cache home changed".into()));
            }
            directory
                .read(&key, limit)
                .map_err(|_| Unkeyable("the cache entry could not be read".into()))
        })
        .map_err(|_| Unkeyable("the cache entry could not be read before the deadline".into()))?
    }

    /// The supervisor publishes only after the recorded worker and its whole tree ended cleanly.
    pub fn publish(&self, candidate: Candidate, now: SystemTime) -> Result<Pass, Unkeyable> {
        self.recheck_home()?;
        if candidate.domain != Some(self.domain) && !(cfg!(test) && candidate.domain.is_none()) {
            return Err(Unkeyable(
                "the pass belongs to another project or cache home".into(),
            ));
        }
        if candidate
            .clock
            .as_ref()
            .is_some_and(|clock| !clock.is_fresh(now))
        {
            return Err(Unkeyable(
                "the clock fact expired before publication".into(),
            ));
        }
        let key = candidate.key.hex();
        if self.directory.failed(&key).map_err(|_| {
            Unkeyable("the result key's failure history could not be checked".into())
        })? {
            return Err(Unkeyable("this result key recorded a failure".into()));
        }
        let passed_at_unix = now
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Unkeyable("the system clock cannot date the passing run".into()))?
            .as_secs();
        let pass = Pass {
            run_id: candidate.run_id,
            passed_at_unix,
            wall_ms: Some(candidate.wall_ms),
            clock: candidate.clock,
        };
        let receipt = Receipt {
            key,
            domain: self.domain,
            pass,
        };
        let bytes = serde_json::to_vec(&receipt)
            .map_err(|_| Unkeyable("the passing result could not be encoded".into()))?;
        let hint = candidate
            .inputs
            .map(|(selector, paths)| make_hint(selector, paths, passed_at_unix))
            .transpose()?;
        if let Some((key, bytes)) = hint {
            self.directory
                .publish(&key, passed_at_unix, &bytes)
                .map_err(|_| Unkeyable("the prior input set could not be saved".into()))?;
        }
        self.directory
            .publish(&receipt.key, passed_at_unix, &bytes)
            .map_err(|_| Unkeyable("the passing result could not be saved".into()))?;
        Ok(receipt.pass)
    }

    pub(crate) fn record_hit(&self, run: &RunIdentity, pass: &Pass) -> Result<(), Unkeyable> {
        self.recheck_home()?;
        let wall_ms = pass
            .wall_ms
            .ok_or_else(|| Unkeyable("the passing result has no measured wall time".into()))?;
        Store::open(&self.home)
            .and_then(|mut store| {
                store.record_cache_hit(&self.project, &run.run_id, &run.target, &run.lane, wall_ms)
            })
            .map_err(|_| Unkeyable("the cache hit could not be recorded".into()))
    }
}

fn make_hint(
    selector: Key,
    paths: BTreeSet<Input>,
    created: u64,
) -> Result<(String, Vec<u8>), Unkeyable> {
    let key = format!("inputs-{}", selector.hex());
    let bytes = serde_json::to_vec(&InputHint {
        selector,
        created,
        paths,
    })
    .map_err(|_| Unkeyable("the input set could not be encoded".into()))?;
    if bytes.len() > MAX_INPUT_HINT {
        return Err(Unkeyable(
            "the input set exceeds the candidate limit".into(),
        ));
    }
    Ok((key, bytes))
}

fn valid_run_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

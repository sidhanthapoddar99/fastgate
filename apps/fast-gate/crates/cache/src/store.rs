use crate::key::{Key, Snapshot};
use crate::{Observation, Unkeyable, ViewBinding, evidence};
use fast_gate_home::{CacheShare, Home, ProjectId, Store, atomic, regular};
use fast_gate_observe::{Evidence, RunIdentity};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const MAX_RECEIPT: usize = 4096;

pub struct Cache {
    directory: PathBuf,
    home: Home,
    project: ProjectId,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pass {
    pub run_id: String,
    pub passed_at_unix: u64,
    #[serde(default)]
    pub wall_ms: Option<u64>,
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
    pass: Pass,
}

/// A candidate to publish in the supervising process once the complete run has ended cleanly.
/// The worker carries this in its private report. Only the opaque digest and run identity cross.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    key: Key,
    run_id: String,
    unit: String,
    lane: String,
    wall_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    binding: Option<ViewBinding>,
}

impl Candidate {
    /// The caller obtains the expected identity from its full passing verdict.
    pub fn stage(
        before: Snapshot,
        after: Snapshot,
        run: &RunIdentity,
        recording: &Evidence,
        wall_ms: u64,
    ) -> Result<Self, Unkeyable> {
        Self::stage_in(&before, &after, run, recording, wall_ms)
    }

    pub(crate) fn stage_in(
        before: &Snapshot,
        after: &Snapshot,
        run: &RunIdentity,
        recording: &Evidence,
        wall_ms: u64,
    ) -> Result<Self, Unkeyable> {
        let observed = evidence::observed(run, recording)?;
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
            unit: run.target.clone(),
            lane: run.lane.clone(),
            wall_ms,
            binding: before.binding.clone(),
        })
    }

    pub fn unit(&self) -> &str {
        &self.unit
    }

    pub fn binds(&self, view: &ViewBinding) -> bool {
        self.binding.as_ref() == Some(view)
    }

    pub fn belongs_to(&self, run: &str, units: &[String], lane: &str) -> bool {
        self.run_id == run && units.contains(&self.unit) && self.lane == lane
    }
}

impl Cache {
    pub fn open(home: &Home, project: &ProjectId) -> Result<Self, Unkeyable> {
        home.cache_dir(CacheShare::Results, project)
            .map(|(directory, _)| Self {
                directory,
                home: home.clone(),
                project: project.clone(),
            })
            .map_err(|_| Unkeyable("the project results store could not be opened".into()))
    }

    pub fn find(&self, key: &Key, now: SystemTime) -> Lookup {
        let key = key.hex();
        let bytes = match regular::read(&self.directory.join(&key), MAX_RECEIPT) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Lookup::Miss("no passing result for these inputs"),
            Err(_) => return Lookup::Miss("the passing result could not be read"),
        };
        let Ok(receipt) = serde_json::from_slice::<Receipt>(&bytes) else {
            return Lookup::Miss("the passing result is malformed");
        };
        if receipt.key != key || !valid_run_id(&receipt.pass.run_id) {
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
            Ok(_) => Lookup::Hit(receipt.pass),
            Err(_) => Lookup::Miss("the passing result is dated in the future"),
        }
    }

    /// The supervisor publishes only after the recorded worker and its whole tree ended cleanly.
    pub fn publish(&self, candidate: Candidate, now: SystemTime) -> Result<Pass, Unkeyable> {
        let key = candidate.key.hex();
        let passed_at_unix = now
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Unkeyable("the system clock cannot date the passing run".into()))?
            .as_secs();
        let pass = Pass {
            run_id: candidate.run_id,
            passed_at_unix,
            wall_ms: Some(candidate.wall_ms),
        };
        let receipt = Receipt { key, pass };
        let bytes = serde_json::to_vec(&receipt)
            .map_err(|_| Unkeyable("the passing result could not be encoded".into()))?;
        let _ = atomic::write(&self.directory.join(&receipt.key), &bytes)
            .map_err(|_| Unkeyable("the passing result could not be saved".into()))?;
        Ok(receipt.pass)
    }

    pub(crate) fn record_hit(&self, run: &RunIdentity, pass: &Pass) -> Result<(), Unkeyable> {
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

fn valid_run_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

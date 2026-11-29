use crate::key::{Key, Snapshot};
use crate::{Unkeyable, VerifiedRun};
use fast_gate_home::{CacheShare, Home, ProjectId, atomic, regular};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const MAX_RECEIPT: usize = 4096;

pub struct Cache(PathBuf);

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pass {
    pub run_id: String,
    pub passed_at_unix: u64,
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

impl Cache {
    pub fn open(home: &Home, project: &ProjectId) -> Result<Self, Unkeyable> {
        home.cache_dir(CacheShare::Results, project)
            .map(|(dir, _)| Self(dir))
            .map_err(|_| Unkeyable("the project results store could not be opened".into()))
    }

    pub fn find(&self, key: &Key, now: SystemTime) -> Lookup {
        let key = key.hex();
        let bytes = match regular::read(&self.0.join(&key), MAX_RECEIPT) {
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
            Ok(age) if age < MAX_AGE => Lookup::Hit(receipt.pass),
            Ok(_) => Lookup::Miss("the passing result expired"),
            Err(_) => Lookup::Miss("the passing result is dated in the future"),
        }
    }

    /// Publish only after the recorded execution passed and its inputs were rechecked.
    pub fn publish(
        &self,
        before: Snapshot,
        after: Snapshot,
        run: &VerifiedRun,
        now: SystemTime,
    ) -> Result<Pass, Unkeyable> {
        let key = before.prove(after, run)?.hex();
        let passed_at_unix = now
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Unkeyable("the system clock cannot date the passing run".into()))?
            .as_secs();
        if !valid_run_id(&run.run_id) {
            return Err(Unkeyable("the passing run has an invalid identity".into()));
        }
        let pass = Pass {
            run_id: run.run_id.clone(),
            passed_at_unix,
        };
        let receipt = Receipt { key, pass };
        let bytes = serde_json::to_vec(&receipt)
            .map_err(|_| Unkeyable("the passing result could not be encoded".into()))?;
        let _ = atomic::write(&self.0.join(&receipt.key), &bytes)
            .map_err(|_| Unkeyable("the passing result could not be saved".into()))?;
        Ok(receipt.pass)
    }
}

fn valid_run_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

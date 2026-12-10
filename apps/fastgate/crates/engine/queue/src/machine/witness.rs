//! A launcher records its own descendants while it can verify ancestry. Recovery can
//! pin and signal those identities even after the original parent exits.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The folder beside a launch's acknowledgement where its witness lives.
pub(crate) fn witness_dir(ack: &Path) -> PathBuf {
    ack.with_extension("members")
}

#[derive(Serialize, Deserialize)]
struct Witness<T> {
    boot_id: T,
    members: BTreeMap<u32, u64>,
}

pub(crate) struct GroupWitness {
    markers: PathBuf,
    observed: BTreeMap<u32, u64>,
    next: Instant,
}

impl GroupWitness {
    pub(crate) fn new(ack: &Path) -> Self {
        Self {
            markers: witness_dir(ack),
            observed: BTreeMap::new(),
            next: Instant::now(),
        }
    }

    pub(crate) fn refresh(&mut self, child: u32) -> Result<(), String> {
        if Instant::now() < self.next {
            return Ok(());
        }
        self.next = Instant::now() + Duration::from_millis(250);
        let now = fastgate_exec::isolation::group::members::members(child)?;
        if now == self.observed {
            return Ok(());
        }
        let file = self.markers.join("members.json");
        let tmp = self.markers.join(".members.new");
        let witness = Witness {
            boot_id: crate::store::boot_id().map_err(|d| d.cause)?,
            members: now,
        };
        let data = serde_json::to_vec(&witness).map_err(|e| e.to_string())?;
        if data.len() > fastgate_base::bounded_io::MAX_BYTES {
            return Err("the fallback group identity exceeds 1 MiB".into());
        }
        std::fs::write(&tmp, data)
            .and_then(|()| std::fs::rename(&tmp, &file))
            .map_err(|e| format!("{} could not be written: {e}", file.display()))?;
        self.observed = witness.members;
        Ok(())
    }
}

pub(crate) fn anchors(ack: &Path) -> Result<BTreeMap<u32, u64>, String> {
    let file = witness_dir(ack).join("members.json");
    let raw = crate::store::read_small(&file).map_err(|e| e.cause)?;
    raw.map_or_else(
        || Ok(BTreeMap::new()),
        |raw| {
            let witness: Witness<String> = serde_json::from_slice(&raw)
                .map_err(|e| format!("{} cannot be read: {e}", file.display()))?;
            let boot = crate::store::boot_id().map_err(|d| d.cause)?;
            Ok(if witness.boot_id == boot {
                witness.members
            } else {
                BTreeMap::new()
            })
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_witness_from_this_boot_grants_signal_authority() {
        let root = tempfile::tempdir().expect("fixture");
        let ack = root.path().join("probe.ack");
        let dir = witness_dir(&ack);
        std::fs::create_dir(&dir).expect("witness folder");
        let file = dir.join("members.json");
        let boot = crate::store::boot_id().expect("boot ID");
        let earlier = serde_json::json!({"boot_id": "an-earlier-boot", "members": {"7": 42}});
        std::fs::write(&file, earlier.to_string()).expect("earlier witness");
        assert!(anchors(&ack).expect("read earlier witness").is_empty());

        let owned = Witness {
            boot_id: boot,
            members: BTreeMap::from([(7, 42)]),
        };
        std::fs::write(file, serde_json::to_vec(&owned).expect("encode witness"))
            .expect("descendant witness");
        assert_eq!(anchors(&ack), Ok(owned.members));
    }
}

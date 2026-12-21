//! A launcher records its own descendants while it can verify ancestry. Recovery can
//! pin and signal those identities even after the original parent exits.

use crate::machine::units::group::ledger::{self, Ledger};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The extension of a witness folder's name.
const FOLDER: &str = "members";

/// The folder beside a launch's acknowledgement where its witness lives.
pub(crate) fn witness_dir(ack: &Path) -> PathBuf {
    ack.with_extension(FOLDER)
}

/// Whether an entry of the launch folder has the name of a witness folder.
pub(crate) fn is_witness(name: &str) -> bool {
    Path::new(name).extension().is_some_and(|ext| ext == FOLDER)
}

/// The file inside that folder which names the witnessed members.
pub(crate) fn witness_file(ack: &Path) -> PathBuf {
    ledger::file_in(&witness_dir(ack))
}

pub(crate) struct GroupWitness(Ledger);

impl GroupWitness {
    /// The witness of the launch whose acknowledgement is `ack`, kept by the launcher with process
    /// ID and start `launcher`.
    pub(crate) fn new(ack: &Path, launcher: (u32, u64)) -> Self {
        Self(Ledger::new(&witness_dir(ack), launcher))
    }

    /// Writes the witness at once, naming the launcher and its direct child `child`, before the
    /// payload is let start, so a group that could hold the run's processes always has one.
    pub(crate) fn begin(&mut self, child: u32) -> Result<(), String> {
        self.0.begin(child)
    }

    pub(crate) fn refresh(&mut self, child: u32) -> Result<(), String> {
        self.0.refresh(child)
    }
}

pub(crate) fn anchors(ack: &Path) -> Result<BTreeMap<u32, u64>, String> {
    ledger::read(&witness_file(ack))
}

// A witness is read only where a launcher leads its own group and the boot is named.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn only_a_witness_from_this_boot_grants_signal_authority() {
        let root = tempfile::tempdir().expect("fixture");
        let ack = root.path().join("probe.ack");
        std::fs::create_dir(witness_dir(&ack)).expect("witness folder");
        let file = witness_file(&ack);
        let boot = crate::store::boot_id().expect("boot ID");
        let earlier = serde_json::json!({
            "boot_id": "an-earlier-boot",
            "launcher": {"pid": 5, "ticks": 9},
            "members": [{"pid": 7, "ticks": 42}],
        });
        std::fs::write(&file, earlier.to_string()).expect("earlier witness");
        assert!(anchors(&ack).expect("read earlier witness").is_empty());
        let owned = serde_json::json!({
            "boot_id": boot,
            "launcher": {"pid": 5, "ticks": 9},
            "members": [{"pid": 7, "ticks": 42}],
        });
        std::fs::write(file, owned.to_string()).expect("descendant witness");
        assert_eq!(anchors(&ack), Ok(BTreeMap::from([(7, 42)])));
    }
}

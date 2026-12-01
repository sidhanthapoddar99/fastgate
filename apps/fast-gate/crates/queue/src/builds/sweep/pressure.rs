use super::{Options, checkout_targets, run_on};
use crate::{RunId, Store, model::now_ms};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::Path};

const FILE: &str = "incremental-sweep.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub run: String,
    pub at_ms: u64,
    pub all_incremental: bool,
    pub removed: u64,
    pub reclaimed_bytes: u64,
}

impl Receipt {
    pub(crate) fn read(store: &Store) -> Result<Option<Self>, String> {
        crate::store::read_small(&store.shared_root().join(FILE))
            .map_err(|error| error.cause)
            .and_then(|data| {
                data.map(|bytes| serde_json::from_slice(&bytes).map_err(|error| error.to_string()))
                    .transpose()
            })
    }
}

pub(crate) fn run(store: &Store, id: &RunId, checkout: &Path, devices: &BTreeSet<u64>, all: bool) {
    let options = Options {
        apply: true,
        all_incremental: all,
    };
    let report = run_on(
        &checkout_targets(checkout).into_iter().collect(),
        options,
        Some(devices),
    );
    if report.removed == 0 {
        return;
    }
    eprintln!(
        "fast-gate: run {id}: Cargo incremental sweep removed {} directories with {} in estimated reclaimable blocks",
        report.removed,
        crate::bytes(report.reclaimed_bytes),
    );
    let record = Receipt {
        run: id.to_string(),
        at_ms: now_ms(),
        all_incremental: all,
        removed: report.removed,
        reclaimed_bytes: report.reclaimed_bytes,
    };
    if let Ok(data) = serde_json::to_vec(&record)
        && let Err(fault) = fast_gate_home::atomic::write(&store.shared_root().join(FILE), &data)
    {
        eprintln!("fast-gate: run {id}: Cargo incremental sweep receipt: {fault}");
    }
}

//! When each project last got a grant, `turns.json`: projects with as many runs going take turns
//! by it, so a project whose run just ended does not win again on the age of its next ticket. It
//! changes only under the admission lock. It is a cache of turns, not anyone's room, so one that
//! cannot be read starts empty.

use super::open::read_small;
use super::{Admission, Store, io};
use crate::model::{FORMAT, now_ms};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const FILE: &str = "turns.json";

/// A project's last grant is forgotten after a day.
const KEEP_MS: u64 = 86_400_000;

#[derive(Debug, Default, Serialize, Deserialize)]
struct Turns {
    format: u32,
    /// Each project's last grant, in milliseconds since the epoch.
    served: BTreeMap<String, u64>,
}

impl Store {
    /// When each project last got a grant.
    pub fn served(&self, _: &Admission) -> BTreeMap<String, u64> {
        self.read_turns().served
    }

    /// Notes a grant to `project` now.
    pub(crate) fn serve(&self, _: &Admission, project: &str) -> fast_gate_diag::Result<()> {
        let mut turns = self.read_turns();
        let now = now_ms();
        turns.format = FORMAT;
        turns
            .served
            .retain(|_, at| now.saturating_sub(*at) < KEEP_MS);
        turns.served.insert(project.to_owned(), now);
        let path = self.root.join(FILE);
        let tmp = self.root.join(".turns.new");
        let bytes = serde_json::to_vec(&turns).map_err(|e| io(&path, "written", &e.into()))?;
        std::fs::write(&tmp, bytes).map_err(|e| io(&tmp, "written", &e))?;
        std::fs::rename(&tmp, &path).map_err(|e| io(&path, "written", &e))
    }

    fn read_turns(&self) -> Turns {
        read_small(&self.root.join(FILE))
            .ok()
            .flatten()
            .and_then(|b| serde_json::from_slice::<Turns>(&b).ok())
            .filter(|t| t.format == FORMAT)
            .unwrap_or_default()
    }
}

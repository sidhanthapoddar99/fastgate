//! When each project last got a grant, `turns.json`: projects with as many runs going take turns
//! by it, so a project whose run just ended does not win again on the age of its next ticket. It
//! changes only under the admission lock. A missing file is the first use; one that cannot be read
//! or is in another format is an error, because turns read wrongly would let one project win again
//! and again unseen. Its writes are atomic, so only another writer or a hand makes it so.

use super::open::read_small;
use super::{Admission, Store, io};
use crate::model::{FORMAT, now_ms};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const FILE: &str = "turns.json";

/// The count of runs that registered.
const SEQ: &str = "seq";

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
    pub fn served(&self, _: &Admission) -> fast_gate_diag::Result<BTreeMap<String, u64>> {
        Ok(self.read_turns()?.served)
    }

    /// Notes a grant to `project` now.
    pub(crate) fn serve(&self, _: &Admission, project: &str) -> fast_gate_diag::Result<()> {
        let mut turns = self.read_turns()?;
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

    fn read_turns(&self) -> fast_gate_diag::Result<Turns> {
        let path = self.root.join(FILE);
        let Some(bytes) = read_small(&path)? else {
            return Ok(Turns::default());
        };
        let bad = |why: String| {
            Box::new(Diagnostic::error(
                &code::UNREADABLE_ENTRY,
                format!(
                    "{} cannot be read: {why}; remove it to start the projects' turns afresh",
                    path.display()
                ),
            ))
        };
        let turns: Turns = serde_json::from_slice(&bytes).map_err(|e| bad(e.to_string()))?;
        if turns.format != FORMAT {
            return Err(bad(format!("it is in format {}", turns.format)));
        }
        Ok(turns)
    }

    /// The next number in the count of runs that registered, under the admission lock: `seq`,
    /// a number that only grows. A missing count starts at 1; one that cannot be read is an error,
    /// because a count started again would put new runs before old ones.
    pub(crate) fn next_seq(&self, _: &Admission) -> fast_gate_diag::Result<u64> {
        let path = self.root.join(SEQ);
        let last: u64 = match read_small(&path)? {
            None => 0,
            Some(bytes) => std::str::from_utf8(&bytes)
                .ok()
                .and_then(|t| t.trim().parse().ok())
                .ok_or_else(|| {
                    Box::new(Diagnostic::error(
                        &code::UNREADABLE_ENTRY,
                        format!("{} does not hold a count", path.display()),
                    ))
                })?,
        };
        let next = last + 1;
        let tmp = self.root.join(".seq.new");
        std::fs::write(&tmp, next.to_string()).map_err(|e| io(&tmp, "written", &e))?;
        std::fs::rename(&tmp, &path).map_err(|e| io(&path, "written", &e))?;
        Ok(next)
    }
}

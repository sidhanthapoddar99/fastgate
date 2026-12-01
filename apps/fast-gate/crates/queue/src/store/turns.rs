//! When each project last got a grant, `turns.json`: projects with as many runs going take turns
//! by it, so a project whose run just ended does not win again on the age of its next ticket. It
//! changes only under the admission lock. A missing file is the first use; one that cannot be read
//! or is in another format is an error, because turns read wrongly would let one project win again
//! and again unseen. Its writes are atomic, so only another writer or a hand makes it so.

use super::open::{open, read_bounded, read_small};
use super::{Admission, Store, io, staged};
use crate::bounded_io::MAX_BYTES;
use crate::model::{FORMAT, now_ms};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BTreeMap;

const FILE: &str = "turns.json";

/// The count of runs that registered.
const SEQ: &str = "seq";

/// A project's last grant is forgotten after a day.
const KEEP_MS: u64 = 86_400_000;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
struct Turns {
    format: u32,
    /// Each project's last grant, in milliseconds since the epoch.
    served: BTreeMap<String, u64>,
}

impl Turns {
    /// Retain the newest grants first, including the grant being written even if time went back.
    fn compact(&mut self, newest: Option<&str>) -> serde_json::Result<()> {
        let mut entries: Vec<_> = std::mem::take(&mut self.served).into_iter().collect();
        entries.sort_unstable_by_key(|(p, at)| Reverse((newest == Some(p), *at)));
        let mut remaining = MAX_BYTES - serde_json::to_vec(self)?.len();
        for (key, at) in entries {
            // The JSON tuple adds two brackets and a comma. This bounds the object's colon and
            // comma with one byte to spare, including keys that need escaping.
            let bytes = serde_json::to_vec(&(&key, at))?.len();
            if let Some(left) = remaining.checked_sub(bytes) {
                self.served.insert(key, at);
                remaining = left;
            }
        }
        Ok(())
    }
}

pub(super) struct PreparedTurn {
    before: Turns,
    file: staged::Prepared,
}

impl Store {
    /// When each project last got a grant. Writes compact oversized old hints.
    pub fn served(&self, _: &Admission) -> fast_gate_diag::Result<BTreeMap<String, u64>> {
        self.served_locked()
    }

    pub(super) fn served_locked(&self) -> fast_gate_diag::Result<BTreeMap<String, u64>> {
        Ok(self.read_turns()?.served)
    }

    /// When each project last got a grant, for a reader that holds no lock. The file is written
    /// whole by a rename, so a reader sees one version or the other, never a mix.
    pub(crate) fn served_unlocked(&self) -> fast_gate_diag::Result<BTreeMap<String, u64>> {
        self.served_locked()
    }

    /// Notes a grant to `project` now.
    pub(crate) fn serve(&self, _: &Admission, project: &str) -> fast_gate_diag::Result<()> {
        let mut turns = self.read_turns()?;
        turns.format = FORMAT;
        turns.served.insert(project.to_owned(), now_ms());
        self.write_turns(&mut turns, Some(project))
    }

    pub(super) fn stage_turn(
        &self,
        project: &str,
        deadline: std::time::Instant,
    ) -> fast_gate_diag::Result<PreparedTurn> {
        let before = self.read_turns()?;
        let mut after = before.clone();
        after.format = FORMAT;
        after.served.insert(project.to_owned(), now_ms());
        let path = self.root.join(FILE);
        let bytes = Self::encode_turns(&path, &mut after, Some(project))?;
        let file = staged::Prepared::new(path, bytes, deadline, false)?;
        Ok(PreparedTurn { before, file })
    }

    pub(super) fn matches_turn(&self, turn: &PreparedTurn) -> fast_gate_diag::Result<bool> {
        Ok(self.read_turns()? == turn.before)
    }

    pub(super) fn install_turn(
        &self,
        turn: PreparedTurn,
    ) -> fast_gate_diag::Result<staged::Installed> {
        turn.file.check_parent(self.pinned(""))?;
        turn.file.install(true)
    }

    fn write_turns(&self, turns: &mut Turns, newest: Option<&str>) -> fast_gate_diag::Result<()> {
        let path = self.root.join(FILE);
        let bytes = Self::encode_turns(&path, turns, newest)?;
        let _ = fast_gate_home::atomic::write(&path, &bytes)
            .map_err(|d| io(&path, "written", &std::io::Error::other(d.cause)))?;
        Ok(())
    }

    fn encode_turns(
        path: &std::path::Path,
        turns: &mut Turns,
        newest: Option<&str>,
    ) -> fast_gate_diag::Result<Vec<u8>> {
        let encode =
            |turns: &Turns| serde_json::to_vec(turns).map_err(|e| io(path, "written", &e.into()));
        let now = now_ms();
        turns
            .served
            .retain(|_, at| now.saturating_sub(*at) < KEEP_MS);
        let mut bytes = encode(turns)?;
        if bytes.len() > MAX_BYTES {
            turns
                .compact(newest)
                .map_err(|e| io(path, "written", &e.into()))?;
            bytes = encode(turns)?;
        }
        Ok(bytes)
    }

    fn read_turns(&self) -> fast_gate_diag::Result<Turns> {
        let path = self.root.join(FILE);
        let Some(opened) = open(&path)? else {
            return Ok(Turns::default());
        };
        // The single immediate grant path in an earlier writer could make an arbitrarily
        // large file using a library-supplied project name. This history is a fairness hint.
        // Recover extreme files without reading an unbounded number of bytes.
        let limit = 2 * MAX_BYTES + 32;
        let len = opened
            .file
            .metadata()
            .map_err(|e| io(&path, "read", &e))?
            .len();
        if len > limit as u64 {
            return Ok(Turns {
                format: FORMAT,
                served: BTreeMap::new(),
            });
        }
        let bytes = read_bounded(&opened, &path, limit)?;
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
        let next = last.checked_add(1).ok_or_else(|| {
            io(
                &path,
                "incremented",
                &std::io::Error::other("registration count exhausted"),
            )
        })?;
        let tmp = self.root.join(".seq.new");
        std::fs::write(&tmp, next.to_string()).map_err(|e| io(&tmp, "written", &e))?;
        std::fs::rename(&tmp, &path).map_err(|e| io(&path, "written", &e))?;
        Ok(next)
    }
}

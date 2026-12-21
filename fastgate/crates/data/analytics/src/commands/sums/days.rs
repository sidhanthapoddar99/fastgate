//! Each local day's commands of one project: what the day lists of the commands read show.

use super::Added;
use crate::timings::nanos;
use rusqlite::{Transaction, params};
use std::time::Duration;

/// A day, a project, and whether its commands were narrowed.
pub(crate) type DayKey = (String, String, bool);

/// What one day's commands of one project add up to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DayCommand {
    pub(crate) passed: u64,
    pub(crate) failed: u64,
    pub(crate) not_run: u64,
    pub(crate) interrupted: u64,
    /// The sums of the five parts: waited, ready, built, tested, finished. A stopped command's
    /// time says nothing of how a run goes, so it adds neither parts nor an unknown.
    pub(crate) parts: [Duration; 5],
    pub(crate) parts_unknown: u64,
}

impl DayCommand {
    /// One command that ended with `exit`, with its parts when it split its time.
    pub(super) fn of(exit: i64, parts: Option<[Duration; 5]>) -> Self {
        let mut day = Self::default();
        match exit {
            0 => day.passed = 1,
            1 => day.failed = 1,
            130 => {
                day.interrupted = 1;
                return day;
            }
            _ => day.not_run = 1,
        }
        match parts {
            Some(parts) => day.parts = parts,
            None => day.parts_unknown = 1,
        }
        day
    }

    pub(crate) fn add(&mut self, o: &Self) {
        self.passed += o.passed;
        self.failed += o.failed;
        self.not_run += o.not_run;
        self.interrupted += o.interrupted;
        for (sum, part) in self.parts.iter_mut().zip(o.parts) {
            *sum += part;
        }
        self.parts_unknown += o.parts_unknown;
    }
}

pub(super) fn write(tx: &Transaction<'_>, added: &Added) -> rusqlite::Result<()> {
    let int = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
    for ((day, project, narrowed), d) in &added.days {
        let [waited, ready, built, tested, finished] = d.parts.map(nanos);
        tx.prepare_cached(
            "INSERT INTO day_command (day, project, narrowed, passed, failed, not_run, interrupted,
               waited_ns, ready_ns, built_ns, tested_ns, finished_ns, parts_unknown)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT (day, project, narrowed) DO UPDATE SET
               passed = passed + excluded.passed, failed = failed + excluded.failed,
               not_run = not_run + excluded.not_run,
               interrupted = interrupted + excluded.interrupted,
               waited_ns = waited_ns + excluded.waited_ns, ready_ns = ready_ns + excluded.ready_ns,
               built_ns = built_ns + excluded.built_ns, tested_ns = tested_ns + excluded.tested_ns,
               finished_ns = finished_ns + excluded.finished_ns,
               parts_unknown = parts_unknown + excluded.parts_unknown",
        )?
        .execute(params![
            day,
            project,
            narrowed,
            int(d.passed),
            int(d.failed),
            int(d.not_run),
            int(d.interrupted),
            waited,
            ready,
            built,
            tested,
            finished,
            int(d.parts_unknown),
        ])?;
    }
    for (((day, project, narrowed), bucket), n) in &added.wholes {
        tx.prepare_cached(
            "INSERT INTO day_whole_spread (day, project, narrowed, bucket, n)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (day, project, narrowed, bucket) DO UPDATE SET n = n + excluded.n",
        )?
        .execute(params![day, project, narrowed, bucket, n])?;
    }
    super::targets::write(tx, added)
}

//! How a project's test targets ended over the last weeks, from the sums that the store keeps of
//! each day. It reads a few rows a day, so it costs the end of a run nothing that shows.

use crate::Reader;
use crate::store::SUMMARIES_SCHEMA;
use crate::timings::read::query;
use std::collections::BTreeMap;

/// The days that count, today with them.
const DAYS: &str = "30";

/// One target's runs of these days, in all worktrees of the project.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Record {
    /// How many full runs passed.
    pub passed: u64,
    /// How many runs were red, narrowed ones with them.
    pub red: u64,
    /// What all of its runs took.
    pub wall_ms: u64,
    /// The days from its first run to its last one, both with them.
    pub days: u64,
}

pub(super) fn records(
    reader: &Reader,
    project: &str,
) -> fastgate_diag::Result<BTreeMap<String, Record>> {
    if reader.schema().written < SUMMARIES_SCHEMA {
        return Ok(BTreeMap::new());
    }
    let since = "date('now', 'localtime', '-' || (?2 - 1) || ' days')";
    let rows = query(
        reader,
        &format!(
            "SELECT d.target, coalesce(f.passed, 0), sum(d.failed), sum(d.wall_ns) / 1000000,
               CAST(julianday(max(d.day)) - julianday(min(d.day)) AS INTEGER) + 1
             FROM target_day d LEFT JOIN (
               SELECT target, sum(n) AS passed FROM target_full_spread
               WHERE day >= {since} AND project = ?1 AND kind = 'test' GROUP BY target
             ) f ON f.target = d.target
             WHERE d.day >= {since} AND d.project = ?1 AND d.kind = 'test' AND d.runs > 0
             GROUP BY d.target"
        ),
        &[project, DAYS],
        |row| {
            let count = |at: usize| row.get::<_, i64>(at).map(|n| u64::try_from(n).unwrap_or(0));
            let record = Record {
                passed: count(1)?,
                red: count(2)?,
                wall_ms: count(3)?,
                days: count(4)?,
            };
            Ok((row.get(0)?, record))
        },
    )?;
    Ok(rows.into_iter().collect())
}

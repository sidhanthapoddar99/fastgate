//! Native checker histories stay separate from test runner statistics.

use crate::{KEEP_RUNS, percentile, read::query};
use fast_gate_home::{Reader, Store};
use rusqlite::params;
use std::time::Duration;

pub struct NativeTimes {
    pub p95: Duration,
    pub median: Duration,
}

pub fn native_times(
    reader: &Reader,
    project: &str,
    unit: &str,
) -> fast_gate_diag::Result<Option<NativeTimes>> {
    if reader.schema()?.written < 7 {
        return Ok(None);
    }
    let times = query(
        reader,
        "SELECT wall_ms FROM native_timing WHERE project = ?1 AND unit = ?2 ORDER BY wall_ms",
        &[project, unit],
        |row| Ok(duration(row.get(0)?)),
    )?;
    Ok((!times.is_empty()).then(|| NativeTimes {
        p95: percentile(&times, 95),
        median: percentile(&times, 50),
    }))
}

fn duration(millis: i64) -> Duration {
    Duration::from_millis(u64::try_from(millis).unwrap_or_default())
}

/// Estimate the warm hit cost. The first hit pays for hashing files in a new checkout.
pub fn native_lookup(
    reader: &Reader,
    project: &str,
    unit: &str,
    worktree: &str,
) -> fast_gate_diag::Result<Option<Duration>> {
    if reader.schema()?.written < 8 {
        return Ok(None);
    }
    let history = query(
        reader,
        "SELECT wall_ms FROM native_lookup WHERE project = ?1 AND unit = ?2 AND worktree = ?3
         ORDER BY sequence DESC LIMIT 8",
        &[project, unit, worktree],
        |row| row.get::<_, Option<i64>>(0),
    )?;
    Ok(warm_cost(&history))
}

fn warm_cost(history: &[Option<i64>]) -> Option<Duration> {
    let bypasses = history.iter().take_while(|time| time.is_none()).count();
    if bypasses >= 5 {
        return None;
    }
    let mut hits: Vec<_> = history.iter().flatten().copied().map(duration).collect();
    hits.pop();
    hits.sort_unstable();
    (!hits.is_empty()).then(|| percentile(&hits, 50))
}

/// A successful lookup supplies its total time. A bypass supplies no lookup time.
pub fn record_native_lookups<'a>(
    store: &mut Store,
    project: &str,
    worktree: &str,
    timings: impl IntoIterator<Item = (&'a str, Option<u64>)>,
) -> fast_gate_diag::Result<()> {
    store.batch(|tx| {
        for (unit, millis) in timings {
            tx.execute(
                "INSERT INTO native_lookup (project, unit, worktree, wall_ms) VALUES (?1, ?2, ?3, ?4)",
                params![project, unit, worktree, millis.map(|ms| i64::try_from(ms).unwrap_or(i64::MAX))],
            )?;
            tx.execute(
                "DELETE FROM native_lookup WHERE project = ?1 AND unit = ?2 AND sequence IN (
                     SELECT sequence FROM native_lookup WHERE project = ?1 AND unit = ?2
                     ORDER BY sequence DESC LIMIT -1 OFFSET 50
                 )",
                params![project, unit],
            )?;
        }
        Ok(())
    })
}

pub fn record_native<'a>(
    store: &mut Store,
    project: &str,
    timings: impl IntoIterator<Item = (&'a str, u64)>,
) -> fast_gate_diag::Result<()> {
    store.batch(|tx| {
        for (unit, millis) in timings {
            tx.execute(
                "INSERT INTO native_timing (project, unit, wall_ms) VALUES (?1, ?2, ?3)",
                params![project, unit, i64::try_from(millis).unwrap_or(i64::MAX)],
            )?;
            tx.execute(
                "DELETE FROM native_timing WHERE project = ?1 AND unit = ?2 AND sequence IN (
                     SELECT sequence FROM native_timing WHERE project = ?1 AND unit = ?2
                     ORDER BY sequence DESC LIMIT -1 OFFSET ?3
                 )",
                params![project, unit, i64::try_from(KEEP_RUNS).unwrap_or(i64::MAX)],
            )?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warm_cost_ignores_the_cold_hit_and_reprobes_after_five_bypasses() {
        assert_eq!(warm_cost(&[Some(50)]), None);
        let history = [None, None, None, None, Some(20), Some(22), Some(50)];
        assert_eq!(warm_cost(&history), Some(Duration::from_millis(20)));
        let history = [None, None, None, None, None, Some(20), Some(22), Some(50)];
        assert_eq!(warm_cost(&history), None);
        assert_eq!(
            warm_cost(&[Some(9), None, Some(50)]),
            Some(Duration::from_millis(9))
        );
    }
}

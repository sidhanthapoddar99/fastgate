//! Native checker histories stay separate from test runner statistics.

use super::{KEEP_RUNS, percentile, read::query};
use crate::store::NATIVE_TIMINGS_SCHEMA;
use crate::{Reader, Store};
use rusqlite::params;
use std::time::Duration;

pub fn native_p95(
    reader: &Reader,
    project: &str,
    unit: &str,
) -> fastgate_diag::Result<Option<Duration>> {
    if reader.schema()?.written < NATIVE_TIMINGS_SCHEMA {
        return Ok(None);
    }
    let times = query(
        reader,
        "SELECT wall_ms FROM native_timing WHERE project = ?1 AND unit = ?2 ORDER BY wall_ms",
        &[project, unit],
        |row| {
            Ok(Duration::from_millis(
                u64::try_from(row.get::<_, i64>(0)?).unwrap_or(0),
            ))
        },
    )?;
    Ok((!times.is_empty()).then(|| percentile(&times, 95)))
}

pub fn record_native<'a>(
    store: &mut Store,
    project: &str,
    timings: impl IntoIterator<Item = (&'a str, u64)>,
) -> fastgate_diag::Result<()> {
    store.batch(|tx| {
        let mut insert = tx.prepare_cached(
            "INSERT INTO native_timing (project, unit, wall_ms) VALUES (?1, ?2, ?3)",
        )?;
        let mut trim = tx.prepare_cached(
            "DELETE FROM native_timing WHERE project = ?1 AND unit = ?2 AND sequence IN (
                 SELECT sequence FROM native_timing WHERE project = ?1 AND unit = ?2
                 ORDER BY sequence DESC LIMIT -1 OFFSET ?3
             )",
        )?;
        for (unit, millis) in timings {
            insert.execute(params![
                project,
                unit,
                i64::try_from(millis).unwrap_or(i64::MAX)
            ])?;
            trim.execute(params![
                project,
                unit,
                i64::try_from(KEEP_RUNS).unwrap_or(i64::MAX)
            ])?;
        }
        Ok(())
    })
}

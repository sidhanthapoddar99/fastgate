//! Scheduling hints from the same full target runs used by the timing report.

use super::{Reader, nanos, read_error};
use crate::store::{CASE_SETS_SCHEMA, COMMANDS_SCHEMA, COMPLETION_SCHEMA};
use crate::timings::percentile;
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::time::Duration;

#[derive(Debug, PartialEq, Eq)]
pub struct Dispatch {
    pub wall: Duration,
    /// Average busy cores rounded up across measured full passes.
    pub cpu_share: Option<NonZeroU32>,
    /// The most tests that one of these runs had. `None` when none of them kept a count.
    pub cases: Option<NonZeroU32>,
}

/// Read only the chosen targets, once apiece, with a single prepared query and snapshot.
/// A missing command record still leaves a useful elapsed time in the timing history.
pub fn dispatch_stats<'a>(
    reader: &Reader,
    project: &str,
    targets: impl IntoIterator<Item = &'a str>,
) -> fastgate_diag::Result<BTreeMap<String, Dispatch>> {
    let version = reader.schema().written;
    let complete = if version >= COMPLETION_SCHEMA {
        "AND t.completion = 'complete'"
    } else {
        ""
    };
    let (cost, join) = if version >= COMMANDS_SCHEMA {
        (
            "c.cpu_ns",
            "LEFT JOIN command_target c ON c.command_id = t.run_id
            AND c.kind = 'test' AND c.target = t.target AND c.status = 'passed'
            AND t.status = 'passed' AND c.wall_ns > 0",
        )
    } else {
        ("NULL", "")
    };
    let (cases, counted) = if version >= CASE_SETS_SCHEMA {
        (
            "s.cases",
            "LEFT JOIN case_set s ON s.run_id = t.run_id AND s.target = t.target",
        )
    } else {
        ("NULL", "")
    };
    let sql = format!(
        "SELECT t.wall_ns, {cost}, {cases} FROM target_run t
        JOIN run r ON r.id = t.run_id {join} {counted}
        WHERE r.project = ?1 AND t.target = ?2 AND t.status IN ('passed', 'failed')
        AND t.wall_ns > 0 AND r.filter IS NULL {complete}"
    );
    reader.in_one_snapshot(|reader| {
        let mut stmt = reader.connection().prepare(&sql).map_err(read_error)?;
        let mut hints = BTreeMap::new();
        for target in targets {
            let rows = stmt.query([project, target]).map_err(read_error)?;
            if let Some(hint) = summarize(rows).map_err(read_error)? {
                hints.insert(target.to_owned(), hint);
            }
        }
        Ok(hints)
    })
}

fn summarize(mut rows: rusqlite::Rows<'_>) -> rusqlite::Result<Option<Dispatch>> {
    let mut times = Vec::new();
    let (mut busy, mut measured) = (0_u128, 0_u128);
    let mut cases = None;
    while let Some(row) = rows.next()? {
        let wall: i64 = row.get(0)?;
        times.push(nanos(wall));
        if let Some(cpu) = row.get::<_, Option<i64>>(1)?
            && cpu >= 0
        {
            busy += cpu as u128;
            measured += wall as u128;
        }
        let had = u32::try_from(row.get::<_, Option<i64>>(2)?.unwrap_or(0)).unwrap_or(u32::MAX);
        cases = cases.max(NonZeroU32::new(had));
    }
    if times.is_empty() {
        return Ok(None);
    }
    times.sort_unstable();
    let cpu_share = if measured > 0 {
        u32::try_from(busy.div_ceil(measured).max(1))
            .ok()
            .and_then(NonZeroU32::new)
    } else {
        None
    };
    Ok(Some(Dispatch {
        wall: percentile(&times, 50),
        cpu_share,
        cases,
    }))
}

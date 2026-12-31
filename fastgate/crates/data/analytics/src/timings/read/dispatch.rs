//! Scheduling hints from the same full target runs used by the timing report.

use super::{Reader, nanos, read_error};
use crate::store::{CASE_SETS_SCHEMA, COMMANDS_SCHEMA, COMPLETION_SCHEMA};
use crate::timings::cases::added_up;
use crate::timings::percentile;
use rusqlite::OptionalExtension;
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::time::Duration;

/// Wall and CPU together from the fastest complete pass of this filter. A slow start on
/// one thread should not hide a previous run that made use of many. The timing ledger
/// bounds the number of partial runs per target, however many different filters were used.
pub fn filtered_pass(
    reader: &Reader,
    project: &str,
    target: &str,
    filter: &str,
) -> fastgate_diag::Result<Option<(Duration, Duration)>> {
    if reader.schema().written < COMMANDS_SCHEMA {
        return Ok(None);
    }
    reader
        .connection()
        .query_row(
            "SELECT t.wall_ns, c.cpu_ns FROM target_run t
             JOIN run r ON r.id = t.run_id
             JOIN command_target c ON c.command_id = t.run_id AND c.target = t.target
             WHERE r.project = ?1 AND t.target = ?2 AND r.filter = ?3
             AND t.status = 'passed' AND t.completion = 'complete' AND t.wall_ns > 0
             AND c.kind = 'test' AND c.status = 'passed' AND c.wall_ns > 0 AND c.cpu_ns > 0
             ORDER BY t.wall_ns, r.started_ms DESC, r.id DESC LIMIT 1",
            [project, target, filter],
            |row| Ok((nanos(row.get(0)?), nanos(row.get(1)?))),
        )
        .optional()
        .map_err(read_error)
}

#[derive(Debug, PartialEq, Eq)]
pub struct Dispatch {
    pub wall: Duration,
    /// How long it takes on one thread, as far as these runs tell: its usual time, its usual core
    /// time or the times of its tests added up, whichever is the longest. The last one also counts
    /// what its tests wait for, such as a service or a timer, and is about the same on any number of
    /// threads, so a run on few threads never makes the next one ask for few.
    pub work: Duration,
    /// The times of its tests added up. No wait for a thread is in them.
    pub tests: Option<Duration>,
    /// The times of the tests of each of its parts added up. A part that is one command is one test.
    pub parts: BTreeMap<String, Duration>,
    /// The largest full-run count, if at least one run passed. A crash can hide later tests.
    pub cases: Option<NonZeroU32>,
}

/// Read only the chosen targets, once apiece, with a single prepared query and snapshot. A
/// missing command record still leaves a useful elapsed time in the timing history. Beside each
/// target stands whether to add up its parts too, because that also reads the names of its tests.
pub fn dispatch_stats<'a>(
    reader: &Reader,
    project: &str,
    targets: impl IntoIterator<Item = (&'a str, bool)>,
) -> fastgate_diag::Result<BTreeMap<String, Dispatch>> {
    dispatch_with(reader, project, targets, |_, _| {})
}

/// One target in the dispatch snapshot. Its case list is only needed for some filters.
pub struct Sample<'a> {
    reader: &'a Reader,
    project: &'a str,
    target: &'a str,
    total: Option<(String, Duration)>,
}

impl Sample<'_> {
    /// Start time and case IDs of the newest complete pass with this filter or no filter.
    pub fn newest_cases(
        &mut self,
        filter: &str,
    ) -> fastgate_diag::Result<Option<(std::time::SystemTime, Vec<String>)>> {
        if self.reader.schema().written < CASE_SETS_SCHEMA.max(COMPLETION_SCHEMA) {
            return Ok(None);
        }
        let sql = "SELECT r.id, r.started_ms FROM target_run t JOIN run r ON r.id = t.run_id
                   WHERE r.project = ?1 AND t.target = ?2 AND (r.filter IS NULL OR r.filter = ?3)
                   AND t.status = 'passed' AND t.completion = 'complete'
                   ORDER BY r.started_ms DESC, r.id DESC LIMIT 1";
        let conn = self.reader.connection();
        let mut stmt = conn.prepare_cached(sql).map_err(read_error)?;
        let run: Option<(String, i64)> = stmt
            .query_row([self.project, self.target, filter], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()
            .map_err(read_error)?;
        let Some((run, started_ms)) = run else {
            return Ok(None);
        };
        let Ok(ms) = u64::try_from(started_ms) else {
            return Ok(None);
        };
        let started = std::time::SystemTime::UNIX_EPOCH + Duration::from_millis(ms);
        let mut ids = Vec::new();
        let key = (run.as_str(), self.target);
        let (sum, _) = added_up(self.reader, key, false, Some(&mut ids))?;
        self.total = Some((run, sum));
        Ok(Some((started, ids)))
    }
}

fn dispatch_query(version: u32) -> String {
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
    format!(
        "SELECT t.wall_ns, {cost}, {cases}, r.id, t.status = 'passed' FROM target_run t
        JOIN run r ON r.id = t.run_id {join} {counted}
        WHERE r.project = ?1 AND t.target = ?2 AND t.status IN ('passed', 'failed')
        AND t.wall_ns > 0 AND r.filter IS NULL {complete}
        ORDER BY r.started_ms DESC, r.id DESC"
    )
}

/// Like [`dispatch_stats`], with a chance to read each target's names in the same snapshot,
/// even for targets that have only had filtered runs.
pub fn dispatch_with<'a>(
    reader: &Reader,
    project: &str,
    targets: impl IntoIterator<Item = (&'a str, bool)>,
    mut inspect: impl FnMut(&str, &mut Sample<'_>),
) -> fastgate_diag::Result<BTreeMap<String, Dispatch>> {
    let sql = dispatch_query(reader.schema().written);
    reader.in_one_snapshot(|reader| {
        let mut stmt = reader.connection().prepare(&sql).map_err(read_error)?;
        let mut hints = BTreeMap::new();
        for (target, has_parts) in targets {
            let mut sample = Sample {
                reader,
                project,
                target,
                total: None,
            };
            inspect(target, &mut sample);
            let rows = stmt.query([project, target]).map_err(read_error)?;
            let Some((mut hint, counted)) = summarize(rows).map_err(read_error)? else {
                continue;
            };
            if let Some(run) = counted {
                // A damaged record costs its target this one number, and no other target its hint.
                let (tests, parts) = match sample.total {
                    Some((id, sum)) if !has_parts && id == run => (sum, BTreeMap::new()),
                    _ => added_up(reader, (&run, target), has_parts, None).unwrap_or_default(),
                };
                hint.work = hint.work.max(tests);
                hint.tests = (!tests.is_zero()).then_some(tests);
                hint.parts = parts;
            }
            hints.insert(target.to_owned(), hint);
        }
        Ok(hints)
    })
}

/// The hint without the times of the tests, and the newest run that kept them.
fn summarize(mut rows: rusqlite::Rows<'_>) -> rusqlite::Result<Option<(Dispatch, Option<String>)>> {
    let (mut times, mut works) = (Vec::new(), Vec::new());
    let (mut cases, mut counted) = (None, None);
    let mut passed = false;
    while let Some(row) = rows.next()? {
        let wall = nanos(row.get(0)?);
        let cpu = row.get::<_, Option<i64>>(1)?.map(nanos);
        times.push(wall);
        works.push(wall.max(cpu.unwrap_or_default()));
        let had = u32::try_from(row.get::<_, Option<i64>>(2)?.unwrap_or(0)).unwrap_or(u32::MAX);
        if had > 0 && counted.is_none() {
            counted = Some(row.get(3)?);
        }
        cases = cases.max(NonZeroU32::new(had));
        // A pass that kept no count cannot vouch for the count of a failed run.
        passed |= had > 0 && row.get::<_, bool>(4)?;
    }
    if times.is_empty() {
        return Ok(None);
    }
    times.sort_unstable();
    works.sort_unstable();
    let hint = Dispatch {
        wall: percentile(&times, 50),
        work: percentile(&works, 50),
        tests: None,
        parts: BTreeMap::new(),
        cases: cases.filter(|_| passed),
    };
    Ok(Some((hint, counted)))
}

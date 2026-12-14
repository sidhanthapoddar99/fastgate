//! What a new run of a target can expect, from the store's newest full run of it: how many cases
//! it has, and how long its longest one takes.

use super::read::{nanos, query};
use crate::Reader;
use crate::store::{CASE_KEYS_SCHEMA, CASE_SETS_SCHEMA, COMPLETION_SCHEMA};
use std::time::Duration;

/// How many first attempts of cases the target's newest full run recorded: the count a new run of
/// it can expect. Only a run that recorded a case counts, because a build that failed before any
/// case ran says nothing of how many there are. `None` when no full run that ended `passed` or
/// `failed` recorded one, so no count is ever guessed, and never 0.
pub fn last_case_count(
    reader: &Reader,
    project: &str,
    target: &str,
) -> fastgate_diag::Result<Option<usize>> {
    let counted = newest_run(reader, project, target)?.map(|(cases, _)| cases);
    Ok(counted
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n > 0))
}

/// The longest first attempt of a case in the target's newest full run: however many threads a new
/// run of the target gets, it needs at least about this long. `None` as for [`last_case_count`].
pub fn longest_case(
    reader: &Reader,
    project: &str,
    target: &str,
) -> fastgate_diag::Result<Option<Duration>> {
    let longest = newest_run(reader, project, target)?.and_then(|(_, longest)| longest);
    Ok(longest.map(nanos))
}

/// How many first attempts of cases the target's newest full run with a case recorded, and the
/// longest one's time in nanoseconds.
fn newest_run(
    reader: &Reader,
    project: &str,
    target: &str,
) -> fastgate_diag::Result<Option<(i64, Option<i64>)>> {
    reader.in_one_snapshot(|reader| newest_run_now(reader, project, target))
}

fn newest_run_now(
    reader: &Reader,
    project: &str,
    target: &str,
) -> fastgate_diag::Result<Option<(i64, Option<i64>)>> {
    let written = reader.schema()?.written;
    let completion = if written >= COMPLETION_SCHEMA {
        "AND t.completion = 'complete'"
    } else {
        ""
    };
    // A packed run says both in its row. One of an older build is counted over its rows.
    let (packed, counts, has_case) = if written >= CASE_SETS_SCHEMA {
        (
            "LEFT JOIN case_set s ON s.run_id = r.id AND s.target = t.target",
            "s.cases, s.longest_ns",
            "s.cases > 0 OR s.cases IS NULL AND",
        )
    } else {
        ("", "NULL, NULL", "")
    };
    let older = if written >= CASE_KEYS_SCHEMA {
        "SELECT run_id, target, attempt, duration_ns FROM keyed_case_run
         UNION ALL SELECT run_id, target, attempt, duration_ns FROM case_run"
    } else {
        "SELECT run_id, target, attempt, duration_ns FROM case_run"
    };
    let newest = query(
        reader,
        &format!(
            "SELECT r.id, {counts} FROM run r JOIN target_run t ON t.run_id = r.id {packed}
             WHERE r.project = ?1 AND t.target = ?2 AND t.status IN ('passed', 'failed')
             AND r.filter IS NULL {completion}
             AND ({has_case} EXISTS (
                 SELECT 1 FROM ({older}) k
                 WHERE k.run_id = r.id AND k.target = ?2 AND k.attempt = 1
             ))
             ORDER BY r.started_ms DESC, r.id DESC LIMIT 1"
        ),
        &[project, target],
        |row| Ok((row.get::<_, String>(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let Some((run, packed, longest)) = newest.into_iter().next() else {
        return Ok(None);
    };
    if let Some(cases) = packed {
        return Ok(Some((cases, longest)));
    }
    let counted = query(
        reader,
        &format!(
            "SELECT count(*), max(duration_ns) FROM ({older})
             WHERE run_id = ?1 AND target = ?2 AND attempt = 1"
        ),
        &[&run, target],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(counted.into_iter().next())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timings::read::tests::{case, run, target};
    use crate::timings::record;
    use crate::{Store, store::MIGRATIONS};

    #[test]
    fn the_expected_case_count_is_the_newest_full_runs() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        let mut store = Store::open_at(&path, MIGRATIONS).expect("open");
        let reader = || Reader::open(&path, MIGRATIONS).expect("reader");
        record(&mut store, &run("r0", 0), &[target(1)], &[case("a", 1)], 5).expect("record");
        let mut retry = case("b", 1);
        retry.attempt = 2;
        let newest = [case("a", 1), case("b", 1), case("c", 1), retry];
        record(&mut store, &run("r1", 1), &[target(1)], &newest, 5).expect("record");
        let mut filtered = run("r2", 2);
        filtered.filter = Some("a".into());
        record(&mut store, &filtered, &[target(1)], &[case("a", 1)], 5).expect("record");
        assert_eq!(last_case_count(&reader(), "p", "t").unwrap(), Some(3));
        assert_eq!(last_case_count(&reader(), "p", "other").unwrap(), None);
    }

    #[test]
    fn the_longest_case_is_the_newest_full_runs() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        let mut store = Store::open_at(&path, MIGRATIONS).expect("open");
        let reader = || Reader::open(&path, MIGRATIONS).expect("reader");
        record(&mut store, &run("r0", 0), &[target(1)], &[case("a", 90)], 5).expect("record");
        let newest = [case("a", 3), case("b", 7)];
        record(&mut store, &run("r1", 1), &[target(1)], &newest, 5).expect("record");
        let longest = longest_case(&reader(), "p", "t").unwrap();
        assert_eq!(longest, case("b", 7).duration);
        assert_eq!(longest_case(&reader(), "p", "other").unwrap(), None);
    }

    #[test]
    fn a_build_that_failed_before_any_case_leaves_the_count_unknown_or_as_it_was() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        let mut store = Store::open_at(&path, MIGRATIONS).expect("open");
        let reader = || Reader::open(&path, MIGRATIONS).expect("reader");
        let mut broken = target(1);
        broken.status = "failed".into();
        record(&mut store, &run("r0", 0), &[broken.clone()], &[], 5).expect("record");
        assert_eq!(
            last_case_count(&reader(), "p", "t").unwrap(),
            None,
            "a new target whose build failed has no count, not 0"
        );
        record(
            &mut store,
            &run("r1", 1),
            &[target(1)],
            &[case("a", 1), case("b", 1)],
            5,
        )
        .expect("record");
        record(&mut store, &run("r2", 2), &[broken], &[], 5).expect("record");
        assert_eq!(
            last_case_count(&reader(), "p", "t").unwrap(),
            Some(2),
            "a later failed build keeps the count of the run before it"
        );
    }
}

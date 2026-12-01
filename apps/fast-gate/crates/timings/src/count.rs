//! The case count a new run of a target can expect, from the store's newest full run of it.

use crate::read::{COMPLETION_SCHEMA, query};
use fast_gate_home::Reader;

/// How many first attempts of cases the target's newest full run recorded: the count a new run of
/// it can expect. `None` when it has no full run that ended `passed` or `failed`, so no count is
/// ever guessed.
pub fn last_case_count(
    reader: &Reader,
    project: &str,
    target: &str,
) -> fast_gate_diag::Result<Option<usize>> {
    let completion = if reader.schema()?.written >= COMPLETION_SCHEMA {
        "AND t.completion = 'complete'"
    } else {
        ""
    };
    let newest = query(
        reader,
        &format!(
            "SELECT r.id FROM target_run t JOIN run r ON r.id = t.run_id
             WHERE r.project = ?1 AND t.target = ?2 AND t.status IN ('passed', 'failed')
             AND r.filter IS NULL {completion}
             ORDER BY r.started_ms DESC, r.id DESC LIMIT 1"
        ),
        &[project, target],
        |row| row.get::<_, String>(0),
    )?;
    let Some(run) = newest.first() else {
        return Ok(None);
    };
    let source = if reader.schema()?.written >= 3 {
        "SELECT run_id, target, attempt FROM keyed_case_run
         UNION ALL SELECT run_id, target, attempt FROM case_run"
    } else {
        "SELECT run_id, target, attempt FROM case_run"
    };
    let counted = query(
        reader,
        &format!(
            "SELECT count(*) FROM ({source}) c WHERE c.run_id = ?1 AND c.target = ?2 AND c.attempt = 1"
        ),
        &[run.as_str(), target],
        |row| row.get::<_, i64>(0),
    )?;
    Ok(counted.first().map(|n| usize::try_from(*n).unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read::tests::{case, run, target};
    use crate::record;
    use fast_gate_home::{Store, store::MIGRATIONS};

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
}

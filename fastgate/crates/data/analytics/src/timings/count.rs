//! The case count a new run of a target can expect, from the store's newest full run of it.

use super::read::query;
use crate::Reader;
use crate::store::{CASE_KEYS_SCHEMA, COMPLETION_SCHEMA};

/// How many first attempts of cases the target's newest full run recorded: the count a new run of
/// it can expect. Only a run that recorded a case counts, because a build that failed before any
/// case ran says nothing of how many there are. `None` when no full run that ended `passed` or
/// `failed` recorded one, so no count is ever guessed, and never 0.
pub fn last_case_count(
    reader: &Reader,
    project: &str,
    target: &str,
) -> fastgate_diag::Result<Option<usize>> {
    let completion = if reader.schema()?.written >= COMPLETION_SCHEMA {
        "AND t.completion = 'complete'"
    } else {
        ""
    };
    let cases = if reader.schema()?.written >= CASE_KEYS_SCHEMA {
        "SELECT run_id, target, attempt FROM keyed_case_run
         UNION ALL SELECT run_id, target, attempt FROM case_run"
    } else {
        "SELECT run_id, target, attempt FROM case_run"
    };
    let counted = query(
        reader,
        &format!(
            "SELECT count(*) FROM ({cases}) c
             WHERE c.target = ?2 AND c.attempt = 1 AND c.run_id = (
                 SELECT r.id FROM target_run t JOIN run r ON r.id = t.run_id
                 WHERE r.project = ?1 AND t.target = ?2 AND t.status IN ('passed', 'failed')
                 AND r.filter IS NULL {completion}
                 AND EXISTS (
                     SELECT 1 FROM ({cases}) k
                     WHERE k.run_id = r.id AND k.target = ?2 AND k.attempt = 1
                 )
                 ORDER BY r.started_ms DESC, r.id DESC LIMIT 1
             )"
        ),
        &[project, target],
        |row| row.get::<_, i64>(0),
    )?;
    Ok(counted
        .first()
        .and_then(|n| usize::try_from(*n).ok())
        .filter(|n| *n > 0))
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

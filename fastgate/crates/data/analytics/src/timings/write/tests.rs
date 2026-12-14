//! A batch's compiles do not grow with the targets and cases it writes, and a later batch on the
//! same connection compiles no insert again. SQLite's authorizer runs only while a statement
//! compiles, recompiles included, so counting its insert and delete calls counts compiles. A
//! statement whose `LIMIT` or `OFFSET` takes a parameter is recompiled once per later batch,
//! because returning it to the cache clears its bindings, which SQLite treats as a reason to plan
//! it again.

use crate::Store;
use crate::store::MIGRATIONS;
use crate::timings::read::tests::{case, run, target};
use crate::timings::{CaseRow, TargetRow, record, record_native};
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

type Compiles = Arc<Mutex<BTreeMap<String, usize>>>;

/// Counts, per table, how many inserts and deletes SQLite compiles on the store's connection.
fn watch(store: &mut Store) -> Compiles {
    let seen = Compiles::default();
    let log = Arc::clone(&seen);
    store
        .connection_mut()
        .authorizer(Some(move |ctx: AuthContext<'_>| {
            let key = match ctx.action {
                AuthAction::Insert { table_name } => Some(format!("insert {table_name}")),
                AuthAction::Delete { table_name } if ctx.accessor.is_none() => {
                    Some(format!("delete {table_name}"))
                }
                _ => None,
            };
            if let Some(key) = key {
                *log.lock().expect("log").entry(key).or_default() += 1;
            }
            Authorization::Allow
        }))
        .expect("authorizer");
    seen
}

fn take(seen: &Compiles) -> BTreeMap<String, usize> {
    std::mem::take(&mut *seen.lock().expect("log"))
}

fn targets(count: usize) -> Vec<TargetRow> {
    (0..count)
        .map(|i| TargetRow {
            target: format!("t{i}"),
            ..target(1)
        })
        .collect()
}

fn cases(targets: &[TargetRow], each: usize) -> Vec<CaseRow> {
    targets
        .iter()
        .flat_map(|t| {
            (0..each).map(|i| CaseRow {
                target: t.target.clone(),
                ..case(&format!("c{i}"), 5)
            })
        })
        .collect()
}

/// The compiles of each batch of `runs` runs of `count` targets with `each` cases per target, on
/// one fresh store.
fn batches(runs: i64, count: usize, each: usize) -> Vec<BTreeMap<String, usize>> {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    let mut store = Store::open_at(&path, MIGRATIONS).expect("open");
    let seen = watch(&mut store);
    let targets = targets(count);
    let cases = cases(&targets, each);
    (0..runs)
        .map(|i| {
            record(&mut store, &run(&format!("r{i}"), i), &targets, &cases, 2).expect("record");
            take(&seen)
        })
        .collect()
}

#[test]
fn a_run_compiles_its_statements_once_however_many_targets_and_cases_it_writes() {
    let small = batches(3, 2, 3);
    let large = batches(3, 8, 40);
    assert_eq!(
        small, large,
        "the compiles do not grow with targets or cases"
    );
    let first = &large[0];
    for table in ["run", "target_run", "case_set", "case_name"] {
        assert_eq!(first.get(&format!("insert {table}")), Some(&1), "{first:?}");
    }
    for later in &large[1..] {
        assert!(
            later
                .iter()
                .all(|(action, count)| action.starts_with("delete ") && *count == 1),
            "a later batch compiles no insert and each delete at most once: {later:?}"
        );
    }
}

#[test]
fn the_prune_still_keeps_each_targets_last_runs() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    let mut store = Store::open_at(&path, MIGRATIONS).expect("open");
    let targets = targets(3);
    let cases = cases(&targets, 4);
    for i in 0..5 {
        record(&mut store, &run(&format!("r{i}"), i), &targets, &cases, 2).expect("record");
    }
    let mut count = |sql: &str| -> i64 {
        store
            .connection_mut()
            .query_row(sql, [], |r| r.get(0))
            .expect("count")
    };
    assert_eq!(count("SELECT count(*) FROM case_set"), 6);
    assert_eq!(count("SELECT sum(cases) FROM case_set"), 24);
    assert_eq!(count("SELECT count(*) FROM target_run"), 6);
    assert_eq!(count("SELECT count(*) FROM run"), 2);
}

#[test]
fn native_timings_compile_their_insert_and_trim_once_per_batch() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    let mut store = Store::open_at(&path, MIGRATIONS).expect("open");
    let seen = watch(&mut store);
    let units = [("lint", 3), ("typecheck", 4), ("format", 5)];
    record_native(&mut store, "p", units).expect("first");
    let first = take(&seen);
    assert_eq!(first.get("insert native_timing"), Some(&1), "{first:?}");
    assert_eq!(first.get("delete native_timing"), Some(&1), "{first:?}");
    for _ in 0..60 {
        record_native(&mut store, "p", units).expect("next");
        let next = take(&seen);
        assert!(
            !next.contains_key("insert native_timing") && next.len() <= 1,
            "{next:?}"
        );
    }
    let kept: i64 = store
        .connection_mut()
        .query_row(
            "SELECT count(*) FROM native_timing WHERE unit = 'lint'",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(
        i64::try_from(crate::timings::KEEP_RUNS).expect("small"),
        kept
    );
}

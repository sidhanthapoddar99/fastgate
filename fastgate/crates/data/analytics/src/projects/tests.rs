use super::*;
use crate::Store;
use crate::store::MIGRATIONS;
use rusqlite::types::Value;
use std::path::{Path, PathBuf};
use std::time::Instant;

const ROWS: i64 = 40;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// The rows of `here` that a removal of it finds, by the number of the first one.
const OLD: i64 = 1000;
/// Those that came after it began.
const NEW: i64 = 3000;

/// A store where every table has rows of two projects, whatever columns a later step gives it.
fn two_projects(dir: &Path) -> Store {
    made_up(dir, &[(OLD, "here"), (2000, "there")])
}

/// A store where every table has rows of these projects from these numbers on.
fn made_up(dir: &Path, projects: &[(i64, &str)]) -> Store {
    let mut store = Store::open_at(&file(dir), MIGRATIONS).expect("open");
    let conn = store.connection_mut();
    // The rows are made up, so they follow the keys between the tables but not the checks.
    conn.pragma_update(None, "ignore_check_constraints", true)
        .expect("no checks");
    conn.pragma_update(None, "foreign_keys", false)
        .expect("in any order");
    for (first, project) in projects {
        for (table, _) in TABLES {
            for row in 0..ROWS {
                fill(conn, table, project, first + row).expect(table);
            }
        }
    }
    let astray = "SELECT count(*) FROM pragma_foreign_key_check";
    let astray: i64 = conn.query_row(astray, [], |row| row.get(0)).expect("keys");
    assert_eq!(astray, 0, "a made-up row names a row that is not there");
    conn.pragma_update(None, "ignore_check_constraints", false)
        .expect("checks again");
    conn.pragma_update(None, "foreign_keys", true)
        .expect("keys again");
    store
}

fn file(dir: &Path) -> PathBuf {
    dir.join("store.sqlite")
}

/// One row of `table`, whose every cell comes from `number`, and `project` where a column says so.
/// It is of so many days after 1970.
fn fill(conn: &Connection, table: &str, project: &str, number: i64) -> rusqlite::Result<()> {
    let mut columns = conn.prepare("SELECT name, type FROM pragma_table_info(?1)")?;
    let columns: Vec<(String, String)> = columns
        .query_map([table], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let cells = columns.iter().map(|(name, kind)| match kind.as_str() {
        _ if name == "project" => Value::Text(project.to_owned()),
        _ if name == "day" => Value::Text(day(conn, number)),
        _ if name.ends_with("_ms") => Value::Integer(number * DAY_MS),
        "TEXT" => Value::Text(format!("text {number}")),
        "BLOB" => Value::Blob(number.to_be_bytes().to_vec()),
        "REAL" => Value::Real(1.5),
        _ => Value::Integer(number),
    });
    let marks = vec!["?"; columns.len()].join(", ");
    // The step that queues a new command for the sums fills that table by itself.
    let sql = format!("INSERT OR IGNORE INTO {table} VALUES ({marks})");
    conn.execute(&sql, rusqlite::params_from_iter(cells))
        .map(drop)
}

fn day(conn: &Connection, number: i64) -> String {
    let sql = "SELECT date(?1 / 1000, 'unixepoch', 'localtime')";
    conn.query_row(sql, [number * DAY_MS], |row| row.get(0))
        .expect("a day")
}

/// Every row of every table. Each made-up one is told by the numbers in it, so what a removal should
/// leave does not depend on the conditions that the removal works with.
fn all(dir: &Path) -> BTreeMap<&'static str, Vec<String>> {
    let reader = Reader::open(&file(dir), MIGRATIONS).expect("reader");
    let mut found = BTreeMap::new();
    for (table, _) in TABLES {
        let sql = format!("SELECT * FROM {table}");
        let mut read = reader.connection().prepare(&sql).expect(&sql);
        let width = read.column_count();
        let cells = |row: &rusqlite::Row<'_>| (0..width).map(|i| row.get(i)).collect();
        let rows = read.query_map([], cells).expect(&sql);
        let rows = rows.map(|row: rusqlite::Result<Vec<Value>>| format!("{:?}", row.expect(&sql)));
        let mut rows: Vec<String> = rows.collect();
        rows.sort();
        found.insert(table, rows);
    }
    found
}

/// What a removal of `here` should leave: every row but its old ones, and every row of a shared
/// table and of the tables in `whole`.
fn all_but_old(dir: &Path, whole: &[&str]) -> BTreeMap<&'static str, Vec<String>> {
    let mut found = all(dir);
    for (table, belongs) in TABLES {
        let rows = found.get_mut(table).expect(table);
        if !matches!(belongs, Belongs::Shared(_)) && !whole.contains(&table) {
            let before = rows.len();
            let is_old = |row: &String| {
                let cells = row.replace(|c: char| !c.is_ascii_digit(), " ");
                let mut numbers = cells.split(' ').filter_map(|n| n.parse().ok());
                let old = OLD..OLD + ROWS;
                numbers.any(|n: i64| old.contains(&n) || old.contains(&(n / DAY_MS)))
                    || (0..ROWS).any(|n| row.contains(&format!("{:?}", (OLD + n).to_be_bytes())))
            };
            rows.retain(|row| !is_old(row));
            assert_eq!(i64::try_from(before - rows.len()), Ok(ROWS), "{table}");
        }
    }
    found
}

#[test]
fn the_list_knows_every_table_of_the_store_and_each_column_that_names_a_project() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = Store::open_at(&file(dir.path()), MIGRATIONS).expect("open");
    let conn = store.connection_mut();
    assert_eq!(
        unknown(conn).expect("tables"),
        [""; 0],
        "say in TABLES how they belong to a project"
    );
    let has = |table: &str, sql: &str| -> bool {
        conn.query_row(&format!("SELECT EXISTS ({sql})"), [table], |row| row.get(0))
            .expect(sql)
    };
    let present = present(conn).expect("tables");
    for (table, belongs) in TABLES {
        assert!(present.contains(table), "{table} is no table of the store");
        let named = "SELECT 1 FROM pragma_table_info(?1) WHERE name = 'project'";
        let of_another = "SELECT 1 FROM pragma_foreign_key_list(?1) WHERE \"table\" IN
           ('run', 'command_run', 'case_group')";
        match belongs {
            Belongs::Shared(why) => assert!(
                !has(table, named) && !has(table, of_another) && !why.is_empty(),
                "{table} holds rows of one project"
            ),
            Belongs::Named(_) => assert!(has(table, named), "{table} has no column `project`"),
            Belongs::Under { .. } => assert!(has(table, of_another), "{table} is under no other"),
        }
    }
}

#[test]
fn a_removal_takes_every_row_of_its_project_and_none_of_another() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = two_projects(dir.path());
    let reader = Reader::open(&file(dir.path()), MIGRATIONS).expect("reader");
    let of_a_project = TABLES
        .iter()
        .filter(|(_, belongs)| belongs.of_project().is_some())
        .count();
    let before = rows(&reader, "here").expect("rows");
    assert_eq!(before.len(), of_a_project, "{before:?}");
    let expected = all_but_old(dir.path(), &[]);

    take(&mut store, "here", i64::MAX, None).expect("removal");

    assert_eq!(rows(&reader, "here").expect("rows"), BTreeMap::new());
    assert_eq!(all(dir.path()), expected);
}

/// What says no time of its own stays whole once a newer command was kept.
#[test]
fn a_removal_takes_only_what_was_there_when_it_began() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = made_up(dir.path(), &[(OLD, "here"), (2000, "there"), (NEW, "here")]);
    let expected = all_but_old(
        dir.path(),
        &["session_project", "native_timing", "cache_hit"],
    );
    let began = 2500 * DAY_MS;
    assert!(take(&mut store, "here", began, None).expect("removal"));
    assert_eq!(all(dir.path()), expected);
}

#[test]
fn a_day_with_a_newer_run_keeps_its_sums() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = two_projects(dir.path());
    // It went on when the removal began, on the day of an old one.
    let went_on = format!(
        "INSERT INTO command_run (id, project, started_ms, command, worktree, fastgate, exit,
           whole_ns) VALUES ('new', 'here', {OLD} * {DAY_MS}, 'run', '/a', '0', 0, 9000000)"
    );
    store.connection_mut().execute_batch(&went_on).expect("row");
    let began = OLD * DAY_MS + 8;
    take(&mut store, "here", began, None).expect("removal");
    let count = |sql: &str| -> i64 {
        let of = format!("SELECT count(*) FROM {sql}");
        let reader = Reader::open(&file(dir.path()), MIGRATIONS).expect("reader");
        let conn = reader.connection();
        conn.query_row(&of, [], |row| row.get(0)).expect(sql)
    };
    let shared = day(store.connection_mut(), OLD);
    for sums in ["day_total", "hour_sum", "target_day"] {
        let of_the_day = format!("{sums} WHERE project = 'here' AND day = '{shared}'");
        assert_eq!(count(&of_the_day), 1, "{sums}");
        // The other old rows are of days after the removal began.
        assert_eq!(count(&format!("{sums} WHERE project = 'here'")), ROWS);
    }
    assert_eq!(count("command_run WHERE id = 'new'"), 1);
    assert_eq!(count("command_unsummed WHERE id = 'new'"), 1);
}

#[test]
fn a_removal_without_time_left_takes_nothing_more() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = two_projects(dir.path());
    let before = all(dir.path());
    let ended = take(&mut store, "here", i64::MAX, Some(Instant::now()));
    assert!(!ended.expect("stopped"));
    assert_eq!(all(dir.path()), before);
}

#[test]
fn a_removal_that_was_stopped_at_any_table_is_finished_by_the_next_one() {
    for (table, belongs) in TABLES {
        // Its rows go with those of another table, so nothing is deleted there by itself.
        let with_another = matches!(belongs, Belongs::Under { of, .. } if of != "case_group");
        if belongs.of_project().is_none() || with_another {
            continue;
        }
        let dir = tempfile::tempdir().expect("temp");
        let mut store = two_projects(dir.path());
        let expected = all_but_old(dir.path(), &[]);
        let stop = format!(
            "CREATE TRIGGER stop BEFORE DELETE ON {table}
               WHEN (SELECT count(*) FROM {table}) < {ROWS} * 2 - 20
             BEGIN SELECT RAISE(ABORT, 'stopped'); END"
        );
        store.connection_mut().execute_batch(&stop).expect("stop");
        take(&mut store, "here", i64::MAX, None).expect_err(table);
        assert_ne!(all(dir.path()), expected, "{table} was not stopped");
        store
            .connection_mut()
            .execute_batch("DROP TRIGGER stop")
            .expect("go on");
        take(&mut store, "here", i64::MAX, None).expect(table);
        assert_eq!(all(dir.path()), expected, "stopped at {table}");
    }
}

#[test]
fn a_store_with_a_table_of_a_newer_fastgate_is_left_alone() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = two_projects(dir.path());
    let before = all(dir.path());
    let newer = "CREATE TABLE of_tomorrow (project TEXT)";
    store.connection_mut().execute_batch(newer).expect("table");
    let refused = take(&mut store, "here", i64::MAX, None).expect_err("refused");
    assert_eq!(refused.code.id, code::NEWER_STORE.id);
    assert!(refused.cause.contains("of_tomorrow"), "{}", refused.cause);
    assert_eq!(all(dir.path()), before);
}

#[test]
fn what_is_stored_of_a_project_names_its_runs_and_every_checkout() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = Store::open_at(&file(dir.path()), MIGRATIONS).expect("open");
    store
        .connection_mut()
        .execute_batch(
            "INSERT INTO command_run (id, project, started_ms, command, worktree, fastgate, exit,
               whole_ns)
             VALUES ('1', 'a', 100, 'run', '/a', '0', 0, 1), ('2', 'a', 300, 'run', '/a2', '0', 0, 1),
               ('3', 'a', 200, 'run', '/a', '0', 0, 1);
             INSERT INTO day_total (day, project, kind, target, worktree, runs, failed, reused,
               wall_ns, saved_ns, saved_unknown, write_bytes, write_unknown, cpu_ns, cpu_unknown,
               build_ns, test_ns, phases_unknown)
             VALUES ('2026-12-01', 'a', 'test', 't', '/gone', 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0);
             INSERT INTO native_timing (project, unit, wall_ms) VALUES ('b', 'u', 1);",
        )
        .expect("rows");
    let reader = Reader::open(&file(dir.path()), MIGRATIONS).expect("reader");
    let found = stored(&reader).expect("stored");
    let place = |path: &str, last| (path.to_owned(), last);
    let a = Stored {
        runs: 3,
        last_ms: Some(300),
        checkouts: [
            place("/a", Some(200)),
            place("/a2", Some(300)),
            place("/gone", None),
        ]
        .into(),
    };
    assert_eq!(found["a"], a);
    assert_eq!(found["b"], Stored::default());
}

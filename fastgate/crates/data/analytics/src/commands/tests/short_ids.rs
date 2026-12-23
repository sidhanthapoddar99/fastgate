//! The short ID of each command, whichever build wrote it, and how a command is found by it.

use super::*;
use crate::commands::short_id::AT_ONCE;
use crate::commands::{SHORT_ID_LEAST, SHORT_ID_LEN, find};
use crate::store::SHORT_ID_SCHEMA;

/// The steps of the build before short IDs.
const BEFORE: &[crate::store::Migration] = MIGRATIONS.split_at(SHORT_ID_SCHEMA as usize - 1).0;

fn found(dir: &Path, asked: &str) -> Vec<String> {
    let reader = Reader::open(&dir.join("store.sqlite"), MIGRATIONS).expect("reader");
    let found = find(&reader, asked).expect("looked");
    found.into_iter().map(|c| c.id).collect()
}

fn without(dir: &Path) -> i64 {
    one(
        dir,
        "SELECT count(*) FROM command_run WHERE short_id IS NULL",
    )
}

#[test]
fn two_commands_of_the_same_millisecond_have_two_ids_that_the_store_keeps() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let pair = ["a", "b"].map(|id| Command {
        args: Some(vec!["api".into(), "--no-cache".into()]),
        ..command(id, NOON)
    });
    for c in &pair {
        keep(&mut store, c);
        let short = c.made_short_id();
        assert_eq!(short.len(), SHORT_ID_LEN);
        assert_eq!(found(dir.path(), &short), [c.id.as_str()]);
        assert_eq!(
            found(dir.path(), &short[..SHORT_ID_LEAST].to_uppercase()),
            [c.id.as_str()]
        );
        assert!(found(dir.path(), &short[..SHORT_ID_LEAST - 1]).is_empty());
    }
    assert_ne!(pair[0].made_short_id(), pair[1].made_short_id());
    assert_eq!(without(dir.path()), 0);
}

#[test]
fn a_store_from_before_short_ids_answers_with_the_ids_that_the_upgrade_then_keeps() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    let old = Command {
        args: Some(vec!["--case".into(), "é \"x\"".into()]),
        ..command("old", NOON - 1)
    };
    keep(
        &mut Store::open_at(&path, BEFORE).expect("the build before"),
        &old,
    );
    let short = old.made_short_id();
    assert_eq!(found(dir.path(), &short), ["old"], "read without a change");

    keep(&mut open(dir.path()), &command("new", NOON));
    assert_eq!(without(dir.path()), 0, "the upgrade filled the old row");
    let kept: String = one(
        dir.path(),
        "SELECT short_id FROM command_run WHERE id = 'old'",
    );
    assert_eq!(kept, short);
    assert_eq!(found(dir.path(), &short), ["old"]);
}

#[test]
fn a_write_gives_ids_to_so_many_older_commands_and_the_newest_come_first() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let many = AT_ONCE + 3;
    let older = format!(
        "WITH RECURSIVE n(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM n WHERE n < {many})
         INSERT INTO command_run (id, project, started_ms, command, worktree, fastgate, exit,
           whole_ns)
         SELECT 'old-' || n, 'p', {NOON} + n, 'run', '/w', '0', 0, 1 FROM n"
    );
    store.batch(|tx| tx.execute_batch(&older)).expect("older");
    keep(&mut store, &command("next", NOON + i64::from(many) + 1));
    assert_eq!(
        without(dir.path()),
        3,
        "one write gives no more than so many"
    );
    let newest = "SELECT max(started_ms) FROM command_run WHERE short_id IS NULL";
    assert_eq!(one::<i64>(dir.path(), newest), NOON + 3);

    let first = format!("SELECT id FROM command_run WHERE started_ms = {}", NOON + 1);
    let first: String = one(dir.path(), &first);
    let short = command(&first, NOON + 1).made_short_id();
    assert_eq!(
        found(dir.path(), &short),
        [first.as_str()],
        "without its ID"
    );
    keep(&mut store, &command("last", NOON + i64::from(many) + 2));
    assert_eq!(without(dir.path()), 0, "the next write goes on");
}

#[test]
fn what_an_older_build_writes_beside_this_one_has_an_id_at_once_and_keeps_it() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    keep(&mut open(dir.path()), &command("ours", NOON));
    let theirs = command("theirs", NOON + 1);
    keep(
        &mut Store::open_at(&path, BEFORE).expect("it opens"),
        &theirs,
    );
    assert_eq!(without(dir.path()), 1, "the older build knows no short ID");
    let short = theirs.made_short_id();
    assert_eq!(found(dir.path(), &short), ["theirs"]);

    // An export is read elsewhere, with words hidden, so its rows must hold the ID.
    let snapshot = Reader::snapshot(&path, MIGRATIONS).expect("snapshot");
    let mut dumped = Vec::new();
    let mut each = |table: &str, row: serde_json::Value| {
        if table == "command_run" {
            dumped.push(row["short_id"].clone());
        }
        Ok(())
    };
    snapshot.reader().dump(&mut each).expect("dump");
    assert!(dumped.contains(&serde_json::json!(short)), "{dumped:?}");
    assert_eq!(without(dir.path()), 1, "an export changes nothing");

    keep(&mut open(dir.path()), &command("next", NOON + 2));
    assert_eq!(without(dir.path()), 0);
    assert_eq!(found(dir.path(), &short), ["theirs"]);
}

#[test]
fn a_start_that_fits_two_commands_gives_both_the_newest_first() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    for (at, id) in ["a", "b", "c"].into_iter().enumerate() {
        keep(&mut store, &command(id, NOON + at as i64));
    }
    store
        .batch(|tx| {
            tx.execute_batch(
                "UPDATE command_run SET short_id = 'abcdef000001' WHERE id = 'a';
                 UPDATE command_run SET short_id = 'abcdefffffff' WHERE id = 'b';
                 UPDATE command_run SET short_id = 'abcdee000000' WHERE id = 'c';",
            )
        })
        .expect("ids");
    assert_eq!(found(dir.path(), "abcdef"), ["b", "a"]);
    assert_eq!(found(dir.path(), "abcdef0"), ["a"]);
    assert_eq!(found(dir.path(), "abcdefffffff"), ["b"]);
}

#[test]
fn the_internal_id_and_the_name_of_the_log_folder_find_the_command_too() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let gate = |id: &str, report: &str| Command {
        report: Some(report.into()),
        ..command(id, NOON)
    };
    keep(
        &mut store,
        &gate("1a-1-4", "/h/logs/p/logs/1a-1-0/report.json"),
    );
    keep(
        &mut store,
        &gate("1b-1-4", r"C:\h\logs\p\logs\1b-1-0\report.json"),
    );
    assert_eq!(found(dir.path(), "1a-1-4"), ["1a-1-4"]);
    assert_eq!(found(dir.path(), "1a-1-0"), ["1a-1-4"]);
    assert_eq!(found(dir.path(), "1b-1-0"), ["1b-1-4"]);
    // Only a whole name of a folder is looked for: no path, and no plain hexadecimal text.
    keep(
        &mut store,
        &gate("1c-1-4", "/h/logs/p/logs/abc123abc123abc/report.json"),
    );
    let none = [
        "",
        "/",
        "logs",
        "1-0",
        "1a-1-1",
        "é",
        "logs/1a-1-0",
        r"logs\1a-1-0",
        "abc123abc123abc",
    ];
    for nothing in none {
        let commands = found(dir.path(), nothing);
        assert!(commands.is_empty(), "{nothing:?} found {commands:?}");
    }
}

#[test]
fn a_command_that_both_its_ids_name_is_one_command() {
    let dir = tempfile::tempdir().expect("temp");
    let twice = Command {
        short_id: Some("abcdef000001".into()),
        ..command("abcdef", NOON)
    };
    keep(&mut open(dir.path()), &twice);
    assert_eq!(found(dir.path(), "abcdef"), ["abcdef"]);
}

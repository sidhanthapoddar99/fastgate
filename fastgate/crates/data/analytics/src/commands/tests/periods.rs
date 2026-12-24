//! The commands of a stretch of time, read from this machine's store and from another's rows.

use super::{NOON, command, cost, keep, open};
use crate::Reader;
use crate::commands::{
    Cause, Command, Failed, Reused, first_of_version, newest_end, projects, started_in, versions,
};
use crate::insights::track;
use crate::store::{COMMAND_TABLES, Import, MIGRATIONS};
use std::collections::BTreeMap;
use std::path::Path;

fn reader(dir: &Path) -> Reader {
    Reader::open(&dir.join("store.sqlite"), MIGRATIONS).expect("reader")
}

/// A command with a row in every table.
fn whole(id: &str, at: i64) -> Command {
    Command {
        reused: vec![Reused {
            target: "web".into(),
            origin: "1-0".into(),
            saved: None,
        }],
        failures: vec![Failed {
            cause: Cause {
                target: "api".into(),
                location: Some("src/a.rs:1:2".into()),
                lines: vec!["got 409".into(), "want 200".into()],
            },
            case_id: "a::b".into(),
            status: "failed".into(),
            why: None,
            same_cause: 0,
            same_cases: Vec::new(),
            rerun: Some("fastgate run api".into()),
            log: None,
        }],
        targets: vec![cost("api", Ok(7)), cost("db", Err("unknown".into()))],
        ..command(id, at)
    }
}

/// The rows of every table, as an export writes them.
pub(super) fn dumped(reader: &Reader) -> BTreeMap<String, String> {
    let mut tables: BTreeMap<String, String> = BTreeMap::new();
    let mut each = |table: &str, row: serde_json::Value| {
        let lines = tables.entry(table.to_owned()).or_default();
        lines.push_str(&format!("{row}\n"));
        Ok(())
    };
    reader.dump(&mut each).expect("a dump");
    tables
}

pub(super) fn imported(tables: &BTreeMap<String, String>) -> (Reader, Vec<String>) {
    let mut import = Import::new().expect("a store");
    for table in COMMAND_TABLES {
        let rows = tables.get(table).map_or("", String::as_str);
        import.rows(table, rows.as_bytes()).expect(table);
    }
    import.done().expect("whole")
}

#[test]
fn a_period_holds_what_started_in_it_of_one_project_or_of_all() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let other = Command {
        project: "other".into(),
        fastgate: "9.9.9".into(),
        ..command("c", NOON + 20)
    };
    for one in [command("a", NOON), command("b", NOON + 10), other] {
        keep(&mut store, &one);
    }
    let reader = reader(dir.path());
    let ids = |project: Option<&str>, period: (i64, i64)| -> Vec<String> {
        let found = started_in(&reader, project, period).expect("read");
        found.into_iter().map(|c| c.id).collect()
    };
    assert_eq!(ids(None, (NOON, NOON + 21)), ["a", "b", "c"]);
    assert_eq!(ids(None, (NOON + 1, NOON + 20)), ["b"]);
    assert_eq!(ids(Some("other"), (0, i64::MAX)), ["c"]);
    assert_eq!(projects(&reader).expect("read"), ["other", "p"]);
    let first = |version: &str| first_of_version(&reader, version).expect("read");
    assert_eq!(first("9.9.9"), Some(NOON + 20));
    assert_eq!(first("9.9"), None);
    let mine = command("a", NOON).fastgate;
    assert_eq!(versions(&reader).expect("read"), ["9.9.9".to_owned(), mine]);
    let last = command("c", NOON + 20);
    let end = NOON + 20 + i64::try_from(last.whole.as_millis()).expect("short");
    assert_eq!(newest_end(&reader).expect("read"), Some(end));
}

#[test]
fn an_export_gives_the_commands_its_store_gives() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    for at in 0..3 {
        keep(&mut store, &whole(&format!("1-{at}"), NOON + at));
    }
    let snapshot = Reader::snapshot(&dir.path().join("store.sqlite"), MIGRATIONS).expect("copy");
    let (elsewhere, unknown) = imported(&dumped(snapshot.reader()));
    assert_eq!(unknown, Vec::<String>::new());
    let all = |reader| started_in(reader, None, (0, i64::MAX)).expect("read");
    assert_eq!(all(&elsewhere).len(), 3);
    assert_eq!(all(&elsewhere), all(&reader(dir.path())));
}

#[test]
fn what_an_export_lacks_is_unknown_and_what_this_build_lacks_is_named() {
    let row = r#"{"id":"1-1","project":"p","started_ms":5,"command":"run","worktree":"/w",
        "fastgate":"0.3.0","exit":0,"whole_ns":7,"later":1}"#;
    let mut tables = BTreeMap::from([("command_run".to_owned(), row.replace('\n', ""))]);
    let (elsewhere, unknown) = imported(&tables);
    assert_eq!(unknown, ["command_run.later"]);
    let [one] = &started_in(&elsewhere, None, (0, 9)).expect("read")[..] else {
        panic!("one command");
    };
    assert_eq!((one.short_id.as_deref(), one.grant_bytes), (None, None));
    assert!(one.parts.is_err(), "unknown, and not zero");

    let mut import = Import::new().expect("a store");
    assert!(!import.knows("next_table"));
    assert_eq!(import.done().expect("whole").1, ["next_table"]);

    let bad = [
        r#"{"id":"1-1""#,
        r#"{"id":"1-1","project":["p"]}"#,
        r#"{"id":"1-1","project":"p"}"#,
        r#"{"id\") VALUES (1); DROP TABLE command_run; --":"x"}"#,
    ];
    for row in bad {
        tables.insert("command_run".into(), row.into());
        let mut import = Import::new().expect("a store");
        let failed = import.rows("command_run", row.as_bytes());
        let why = failed.expect_err(row);
        assert!(why.starts_with("row 1 of the table command_run"), "{why}");
    }
}

#[test]
fn a_failure_of_an_older_export_stays_with_an_unknown_cause() {
    let run = r#"{"id":"1-1","project":"p","started_ms":5,"command":"run","worktree":"/w","fastgate":"0.7.0","exit":1,"whole_ns":7}"#;
    let failure = |case: &str| {
        format!(
            r#"{{"command_id":"1-1","target":"t","case_id":"{case}","cause_key":"[redacted]","status":"failed","same_cause":0,"same_cases":""}}"#
        )
    };
    let cause = |text: &str| {
        format!(
            r#"{{"project":"p","cause_key":"[redacted]","target":"t","cause":"{text}","first_ms":5,"last_ms":5}}"#
        )
    };
    let tables = BTreeMap::from([
        ("command_run".to_owned(), run.to_owned()),
        (
            "command_failure".into(),
            [failure("a"), failure("b")].join("\n"),
        ),
        ("failure_cause".into(), [cause("x"), cause("y")].join("\n")),
    ]);
    let (elsewhere, _) = imported(&tables);
    let runs = started_in(&elsewhere, None, (0, 9)).expect("read");
    let failures = &runs[0].failures;
    assert_eq!(failures.len(), 2);
    for failure in failures {
        assert!(failure.cause.lines.iter().all(String::is_empty));
        assert_eq!(failure.cause.location, None);
    }
}

#[test]
fn a_suggestion_of_an_older_export_has_an_unknown_run_and_version() {
    let row = r#"{"project":"p","key":"improve:unused:p","first_ms":5,"last_seen_ms":6,"seen":2,"missing":0,"status":"fixed","set_by":"fastgate","set_ms":7}"#;
    let mut import = Import::new().expect("a store");
    import.rows("suggestion", row.as_bytes()).expect("a row");
    let (elsewhere, unknown) = import.done().expect("whole");
    assert_eq!(unknown, Vec::<String>::new());
    let [one] = &track::read(&elsewhere, "p").expect("read")[..] else {
        panic!("one suggestion");
    };
    assert_eq!((&one.first, &one.last, one.seen), (&None, &None, 2));
    let set = one.set.as_ref().expect("a status that was set");
    assert_eq!(set.fastgate, None);
    assert_eq!(one.shown(), "fixed", "no version says that it is gone");
}

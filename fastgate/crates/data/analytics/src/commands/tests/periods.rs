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

#[test]
fn edits_are_only_timed_verdicts_of_whole_cacheable_commands_in_the_project_and_period() {
    use crate::commands::{Changed, Ended, Parts, Records, edits_in, record_ended};
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    let files = Changed {
        count: 2,
        names: vec!["src/a.rs".into(), "src/b.rs".into()],
    };
    let records = Records {
        changed: Some(files.clone()),
        ..Records::default()
    };
    for id in [
        "ok", "other", "late", "filter", "fresh", "unknown", "stopped",
    ] {
        let mut run = command(id, NOON);
        run.args = Some(vec!["api".into()]);
        run.parts = Ok(Parts {
            waited: Duration::from_secs(1),
            tested: Duration::from_secs(3),
            ..Parts::default()
        });
        match id {
            "other" => run.project = "other".into(),
            "late" => run.started_ms += 1,
            "filter" => run.filter = Some("one".into()),
            "fresh" => run.args = Some(vec!["--no-cache".into()]),
            "unknown" => run.parts = Err("not recorded".into()),
            "stopped" => run.exit = 130,
            _ => {}
        }
        let ended = Ended {
            command: Some(&run),
            records: Some(&records),
            ..Ended::default()
        };
        record_ended(&mut store, ended).unwrap();
    }
    let edits = edits_in(&reader(dir.path()), "p", (NOON, NOON + 1)).unwrap();
    assert_eq!(edits, [(files, Duration::from_secs(3))]);
}

/// A command with a row in every table.
fn whole(id: &str, at: i64) -> Command {
    Command {
        reused: vec![Reused {
            target: "web".into(),
            origin: "1-0".into(),
            saved: None,
            saved_bytes: None,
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
    let row = r#"{"project":"p","key":"FG6918:test:t:","first_ms":5,"last_seen_ms":6,"seen":2,"missing":0,"status":"fixed","set_by":"fastgate","set_ms":7}"#;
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

/// Reference per-run read of child tables, matching the pre-batching queries one command at a time.
fn reference_children(conn: &rusqlite::Connection, runs: &mut [Command]) {
    type TargetRow = (String, String, String, Option<i64>, Option<i64>, i64);
    type FailureRow = (String, String, String, Option<String>, Option<String>);
    let mut targets = conn
        .prepare(
            "SELECT kind, target, status, start_ns, end_ns, wall_ns
             FROM command_target WHERE command_id = ?1 ORDER BY start_ns, target",
        )
        .expect("targets");
    let mut reused = conn
        .prepare(
            "SELECT target, origin, saved_ns FROM command_reused
             WHERE command_id = ?1 ORDER BY target",
        )
        .expect("reused");
    let mut failures = conn
        .prepare(
            "SELECT f.target, f.case_id, f.status, c.location, c.cause
             FROM command_failure f LEFT JOIN failure_cause c
               ON c.project = ?2 AND c.cause_key = f.cause_key
             WHERE f.command_id = ?1 ORDER BY f.rowid",
        )
        .expect("failures");
    let mut units = conn
        .prepare(
            "SELECT step, unit, status, reused FROM command_unit
             WHERE command_id = ?1 ORDER BY step, unit",
        )
        .expect("units");
    for run in runs {
        let got_t: Vec<TargetRow> = targets
            .query_map([&run.id], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })
            .expect("q")
            .collect::<Result<_, _>>()
            .expect("rows");
        let actual_t: Vec<TargetRow> = run
            .targets
            .iter()
            .map(|t| {
                (
                    t.kind.clone(),
                    t.target.clone(),
                    t.status.clone(),
                    t.span.map(|(s, _)| i64::try_from(s.as_nanos()).unwrap()),
                    t.span.map(|(_, e)| i64::try_from(e.as_nanos()).unwrap()),
                    i64::try_from(t.wall.as_nanos()).unwrap(),
                )
            })
            .collect();
        assert_eq!(actual_t, got_t, "targets of {}", run.id);

        let got_r: Vec<(String, String, Option<i64>)> = reused
            .query_map([&run.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .expect("q")
            .collect::<Result<_, _>>()
            .expect("rows");
        let actual_r: Vec<(String, String, Option<i64>)> = run
            .reused
            .iter()
            .map(|r| {
                (
                    r.target.clone(),
                    r.origin.clone(),
                    r.saved.map(|d| i64::try_from(d.as_nanos()).unwrap()),
                )
            })
            .collect();
        assert_eq!(actual_r, got_r, "reused of {}", run.id);

        let got_f: Vec<FailureRow> = failures
            .query_map([&run.id, &run.project], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .expect("q")
            .collect::<Result<_, _>>()
            .expect("rows");
        let actual_f: Vec<FailureRow> = run
            .failures
            .iter()
            .map(|f| {
                (
                    f.cause.target.clone(),
                    f.case_id.clone(),
                    f.status.clone(),
                    f.cause.location.clone(),
                    (!f.cause.lines.is_empty()).then(|| f.cause.lines.join("\n")),
                )
            })
            .collect();
        assert_eq!(actual_f, got_f, "failures of {}", run.id);

        let got_u: Vec<(String, String, String, bool)> = if run.command == "gate" {
            units
                .query_map([&run.id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .expect("q")
                .collect::<Result<_, _>>()
                .expect("rows")
        } else {
            Vec::new()
        };
        let actual_u: Vec<(String, String, String, bool)> = run
            .units
            .iter()
            .map(|u| (u.step.clone(), u.unit.clone(), u.status.clone(), u.reused))
            .collect();
        assert_eq!(actual_u, got_u, "units of {}", run.id);
    }
}

#[test]
fn filtered_period_and_recent_reads_match_per_run_queries_across_projects_and_failures() {
    use crate::commands::{Listing, UnitCost, newest, newest_of_checkouts};
    use std::time::Duration;

    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let mut built = Vec::new();
    for n in 0..24_i64 {
        let project = ["alpha", "beta", "gamma"][usize::try_from(n % 3).unwrap()];
        let worktree = format!("/w/{project}/slot-{}", n % 2);
        // Tie every pair of starts to check id tie-breaking too.
        let started_ms = NOON + (n / 2) * 1_000;
        let mut c = command(&format!("run-{n:02}"), started_ms);
        c.project = project.into();
        c.worktree = worktree;
        if n % 4 == 0 {
            c.command = "gate".into();
            c.units = vec![
                UnitCost {
                    step: "lint".into(),
                    unit: "clippy".into(),
                    status: "passed".into(),
                    reused: false,
                    time: Some(Duration::from_millis(200)),
                    why_ran: None,
                },
                UnitCost {
                    step: "check".into(),
                    unit: "contract".into(),
                    status: "passed".into(),
                    reused: n > 0,
                    time: Some(Duration::from_millis(50)),
                    why_ran: None,
                },
            ];
        }
        if n % 3 == 1 {
            c.filter = Some("--filter api".into());
        }
        let mut t1 = cost("zebra", Ok(10));
        t1.span = Some((Duration::from_millis(50), Duration::from_millis(90)));
        let mut t2 = cost("alpha", Err("no cgroup".into()));
        t2.span = Some((Duration::from_millis(10), Duration::from_millis(40)));
        let mut t3 = cost("mid", Ok(5));
        t3.span = None;
        c.targets = vec![t1, t2, t3];
        if n % 2 == 0 {
            c.reused = vec![
                Reused {
                    target: "web".into(),
                    origin: "o1".into(),
                    saved: Some(Duration::from_millis(300)),
                    saved_bytes: None,
                },
                Reused {
                    target: "api".into(),
                    origin: "o2".into(),
                    saved: None,
                    saved_bytes: None,
                },
            ];
        }
        if n % 3 == 2 {
            c.exit = 1;
            c.failures = vec![
                Failed {
                    cause: Cause {
                        target: "zebra".into(),
                        location: Some("src/z.rs:10:1".into()),
                        lines: vec!["boom".into()],
                    },
                    case_id: "z::one".into(),
                    status: "failed".into(),
                    why: Some("panic".into()),
                    same_cause: 1,
                    same_cases: vec!["z::two".into()],
                    rerun: Some("fastgate run zebra".into()),
                    log: None,
                },
                Failed {
                    cause: Cause {
                        target: "alpha".into(),
                        location: None,
                        lines: vec!["second".into()],
                    },
                    case_id: "a::one".into(),
                    status: "failed".into(),
                    why: None,
                    same_cause: 0,
                    same_cases: Vec::new(),
                    rerun: None,
                    log: None,
                },
            ];
        }
        keep(&mut store, &c);
        built.push(c);
    }
    let reader = reader(dir.path());
    let mut all = started_in(&reader, None, (NOON, NOON + 20_000)).expect("all");
    assert_eq!(all.len(), built.len());
    reference_children(reader.connection(), &mut all);
    // Check single-project index path matches filtering `all`.
    let mut beta = started_in(&reader, Some("beta"), (NOON, NOON + 20_000)).expect("beta");
    let beta_from_all: Vec<Command> = all
        .iter()
        .filter(|c| c.project == "beta")
        .cloned()
        .collect();
    assert_eq!(beta, beta_from_all);
    reference_children(reader.connection(), &mut beta);
    // Check newest (single project, without, and all) and newest_of_checkouts.
    let mut newest_alpha = newest(
        &reader,
        NOON + 50_000,
        Listing {
            project: Some("alpha"),
            without: &[],
            limit: 5,
        },
    )
    .expect("newest")
    .expect("kept");
    assert_eq!(newest_alpha.len(), 5);
    assert!(newest_alpha.iter().all(|c| c.project == "alpha"));
    reference_children(reader.connection(), &mut newest_alpha);
    let hidden = newest(
        &reader,
        NOON + 50_000,
        Listing {
            project: Some("alpha"),
            without: &["alpha".to_owned()],
            limit: 5,
        },
    )
    .expect("hidden")
    .expect("kept");
    assert!(hidden.is_empty());
    let mut checkouts = newest_of_checkouts(&reader, NOON + 50_000, &["gamma".to_owned()])
        .expect("checkouts")
        .expect("kept");
    assert_eq!(checkouts.len(), 4);
    reference_children(reader.connection(), &mut checkouts);
}

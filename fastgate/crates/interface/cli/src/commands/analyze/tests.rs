//! A zip that anyone can have made: how far it is read, what of it is left alone, and that an
//! export keeps what its reader needs. What the command says is in the integration tests.

use super::page::{Column, Page};
use super::zip::{LIMITS, Limits, read};
use super::{answered, live};
use crate::commands::export::{Place, Source, export};
use fastgate_analytics::commands::{Command, Ended, record_ended, started_in};
use fastgate_analytics::store::Store;
use fastgate_tui::analysis::Says;
use serde_json::{Value, to_value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

const ROW: &str = r#"{"id":"1-1","project":"shop","started_ms":5,"command":"run","worktree":"/w","fastgate":"0.7.0","exit":0,"whole_ns":7}"#;
const RUNS: &str = "analytics/command_run.jsonl";

/// A zip in `dir` with these members.
fn zipped(dir: &Path, members: &[(&str, &str)]) -> PathBuf {
    let path = dir.join("made.zip");
    let mut zip = ZipWriter::new(std::fs::File::create(&path).expect("a file"));
    for (name, text) in members {
        zip.start_file(*name, SimpleFileOptions::default())
            .expect("a member");
        zip.write_all(text.as_bytes()).expect("its text");
    }
    zip.finish().expect("a zip");
    path
}

/// How many runs the zip gives, and what of it was skipped.
fn runs(path: &Path, limits: Limits) -> Result<(usize, Vec<String>), String> {
    let (reader, skipped) = read(path, limits)?;
    let runs = started_in(&reader, None, (0, i64::MAX)).expect("a read");
    Ok((runs.len(), skipped))
}

#[test]
fn a_member_is_read_by_its_table_and_no_name_is_a_path() {
    let dir = tempfile::tempdir().expect("temp");
    let inside = dir.path().join("inside");
    std::fs::create_dir(&inside).expect("a folder");
    let absolute = dir.path().join("absolute.txt").display().to_string();
    let path = zipped(
        &inside,
        &[
            ("../outside.txt", "x"),
            (&absolute, "x"),
            ("settings/global.toml", "x"),
            ("analytics/../../outside.jsonl", ROW),
            ("analytics/next_table.jsonl", "no JSON at all"),
            (RUNS, ROW),
            ("run-logs/a.log", "x"),
        ],
    );
    let (found, skipped) = runs(&path, LIMITS).expect("a read");
    assert_eq!(found, 1);
    assert_eq!(skipped, ["../../outside", "next_table"]);
    let names = |folder: &Path| -> Vec<_> {
        let entries = std::fs::read_dir(folder).expect("a folder").flatten();
        entries.map(|entry| entry.file_name()).collect()
    };
    assert_eq!(names(dir.path()), ["inside"]);
    assert_eq!(names(&inside), ["made.zip"]);
}

#[test]
fn how_much_is_unpacked_and_how_many_members_are_read_has_an_end() {
    let dir = tempfile::tempdir().expect("temp");
    let row = ROW.len() as u64;
    let two = format!("{ROW}\n{}", ROW.replace("1-1", "1-2"));
    let path = zipped(dir.path(), &[("a", "x"), ("b", "x"), (RUNS, &two)]);
    let limits = |entries, unpacked| Limits { entries, unpacked };
    assert_eq!(runs(&path, limits(3, 2 * row + 2)), Ok((2, Vec::new())));
    let why = runs(&path, limits(3, 2 * row)).expect_err("too many bytes");
    assert!(why.contains("unpack to more than"), "{why}");
    let why = runs(&path, limits(2, 2 * row + 2)).expect_err("too many members");
    assert_eq!(why, "no table comes among its first 2 files");
}

#[test]
fn what_is_no_export_says_so() {
    let dir = tempfile::tempdir().expect("temp");
    let text = dir.path().join("text.zip");
    std::fs::write(&text, "no zip at all").expect("a file");
    let why = |path: &Path| runs(path, LIMITS).expect_err("no export");
    assert!(why(&text).contains("it is no whole zip"), "{}", why(&text));
    assert!(runs(&dir.path().join("missing.zip"), LIMITS).is_err());
    let other = zipped(dir.path(), &[("notes.txt", "x")]);
    assert!(why(&other).contains("it holds no runs"));
    let bad = zipped(dir.path(), &[(RUNS, "{\"id\":")]);
    assert!(why(&bad).starts_with("row 1 of the table command_run"));
    let cut = zipped(dir.path(), &[(RUNS, ROW)]);
    let bytes = std::fs::read(&cut).expect("its bytes");
    std::fs::write(&cut, &bytes[..60]).expect("cut");
    assert!(runs(&cut, LIMITS).is_err());
}

#[test]
fn nothing_that_a_run_holds_writes_to_the_terminal() {
    let mut page = Page::default();
    page.line("a \u{1b}[31mred\u{1b}[0m\nsecond \u{7}line");
    page.table(
        "names",
        &[Column::Words("name"), Column::Number("n")],
        &[vec!["\u{1b}]0;title\u{7}api\u{202e}".into(), "1".into()]],
    );
    let text = page.into_text();
    let odd = |c: char| c.is_control() && c != '\n' || c == '\u{202e}';
    assert!(!text.contains(odd), "{text:?}");
    assert_eq!(text.lines().count(), 5, "{text:?}");
}

/// A run of the project with this ID.
pub(super) fn run(project: &str) -> Command {
    Command {
        id: "1-1".into(),
        short_id: None,
        project: project.into(),
        started_ms: 1_797_076_800_000,
        saved_ms: None,
        uncommitted: None,
        command: "run".into(),
        args: Some(vec!["api".into()]),
        started_by: fastgate_base::starter::Starter::Unknown,
        worktree: "/srv/w".into(),
        commit: None,
        filter: None,
        fastgate: "0.7.1".into(),
        report: None,
        exit: 0,
        whole: Duration::from_secs(9),
        parts: Err("unknown".into()),
        wait_reason: None,
        wait_kind: None,
        edited: None,
        grant_bytes: None,
        grant_threads: None,
        widths: None,
        targets: Vec::new(),
        reused: Vec::new(),
        units: Vec::new(),
        failures: Vec::new(),
        graph: None,
    }
}

#[test]
fn a_project_named_like_a_column_takes_no_column_out_of_its_export() {
    let dir = tempfile::tempdir().expect("temp");
    let home = dir.path().join("home");
    let kept = run("worktree-1a2b3c4d5e6f");
    let ended = Ended {
        command: Some(&kept),
        ..Ended::default()
    };
    let mut store = Store::open_brief(&fastgate_store::Home::fixture(&home), Duration::ZERO);
    record_ended(store.as_mut().expect("a store"), ended).expect("kept");
    let logs = home.join("logs/worktree-1a2b3c4d5e6f-0f0f0f0f0f0f");
    std::fs::create_dir_all(&logs).expect("a folder");
    std::fs::write(logs.join(".project-id"), "worktree-1a2b3c4d5e6f\n").expect("its ID");
    let source = Source { home, cwd: None };
    let place = Place::given(dir.path().to_path_buf());
    let zip = export(&source, &place, &mut |_| {})
        .expect("an export")
        .path;
    assert_eq!(runs(&zip, LIMITS), Ok((1, Vec::new())));
}

/// An export of a machine that kept a run of each of these projects under each of these versions,
/// the older version first.
fn exported(dir: &Path, projects: &[&str], versions: &[&str]) -> PathBuf {
    let home = dir.join("home");
    let mut store =
        Store::open_brief(&fastgate_store::Home::fixture(&home), Duration::ZERO).expect("a store");
    let mut nth = 0_u32;
    for version in versions {
        for project in projects {
            nth += 1;
            let mut one = run(project);
            one.id = format!("1-{nth}");
            one.started_ms += i64::from(nth) * 60_000;
            one.fastgate = (*version).to_owned();
            one.whole = Duration::from_secs(9 * u64::from(nth));
            one.exit = u8::from(nth == 2);
            let ended = Ended {
                command: Some(&one),
                ..Ended::default()
            };
            record_ended(&mut store, ended).expect("kept");
        }
    }
    let place = Place::given(dir.to_path_buf());
    let source = Source { home, cwd: None };
    export(&source, &place, &mut |_| {})
        .expect("an export")
        .path
}

#[test]
fn the_live_view_is_told_what_the_command_says_with_the_same_words() {
    let dir = tempfile::tempdir().expect("temp");
    let shop = "shop-1a2b3c4d5e6f";
    let zip = exported(dir.path(), &[shop], &["0.7.1", "0.7.2"]);
    let from = ["--from".to_owned(), zip.display().to_string()];
    let json = |found: serde_json::Result<Value>| found.expect("a document");
    for word in ["", "compare", "machine", "reuse", "failures"] {
        let word = Some(word).filter(|word| !word.is_empty());
        let words: Vec<String> = word
            .map(str::to_owned)
            .into_iter()
            .chain(from.clone())
            .collect();
        let told = live::answer(&words).unwrap_or_else(|_| panic!("{words:?}"));
        let m = live::parsed(&words).unwrap_or_else(|_| panic!("{words:?}"));
        let printed = answered(&m).unwrap_or_else(|_| panic!("{words:?}"));
        let (_, printed, _) = printed.parts();
        let (name, found) = match &told.says {
            Says::Summary { summary, worth, .. } => {
                let first = &printed["findings"]["first"];
                assert_eq!(first.as_array().map(Vec::len), Some(worth.first.len()));
                ("summary", json(to_value(summary)))
            }
            Says::Compare { found, .. } => ("comparison", json(to_value(found))),
            Says::Machine { machine, .. } => ("machine", json(to_value(machine))),
            Says::Reuse { reuse, .. } => ("reuse", json(to_value(reuse))),
            Says::Failures { failures, .. } => ("failures", json(to_value(failures))),
            Says::Code { .. } => panic!("an export has no checkout"),
        };
        assert_eq!(printed.get(name), Some(&found), "{words:?}");
        assert_eq!(told.others.export.as_deref(), Some(zip.as_path()));
        assert_eq!(told.others.projects, ["project-1"], "an export names none");
        assert_eq!(told.others.versions, ["0.7.2", "0.7.1"], "the newest first");
    }
    let words = ["story".to_owned(), from[0].clone(), from[1].clone()];
    assert!(live::answer(&words).is_err(), "no page shows it");
    let missing = [
        "--from".to_owned(),
        dir.path().join("gone.zip").display().to_string(),
    ];
    assert!(live::answer(&missing).is_err());
}

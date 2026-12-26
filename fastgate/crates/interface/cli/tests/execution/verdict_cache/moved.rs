//! A target that its stored pass answered, and another target of the same run that then writes what
//! the first one reads. The run ends without a result for the first, and the next runs end green.

use super::whole::{CHECK, CUSTOM, Project, why};
use crate::common::{document, target};
use serde_json::Value;
use std::fs;

const WRITER: &str = "app.writer";

/// Both checks, each with the lines `extra`. The first one reads `out`, which Git ignores.
fn checks(extra: &str) -> String {
    let reader = CUSTOM.replace("reads: []", "reads: ['out/**']");
    format!(
        "{reader}{extra}  writer:\n    type: test\n    run: [sh, write]\n    reuse: false\n{extra}"
    )
}

fn project(app: &str, write: &str) -> Project {
    let project = Project::custom(app);
    project.write(".gitignore", "out/\n");
    project.write("out/kept", "one");
    project.write("write", write);
    project
}

/// One run of both targets, and its exit.
fn both(project: &Project) -> (Value, i32) {
    let mut command = project.sample.kept_command();
    let out = command.args(["run", "--json", WRITER, CHECK]).output();
    document(&out.expect("the binary runs"))
}

/// A run whose writer moved the files of the answered `app.unit`.
#[track_caller]
fn taken_back(project: &Project, file: &str) {
    let (report, exit) = both(project);
    assert_eq!(exit, 3, "{report}");
    assert_eq!(target(&report, WRITER)["status"], "passed", "{report}");
    assert_ne!(target(&report, CHECK)["status"], "passed", "{report}");
    let said = report["diagnostics"].as_array().expect("diagnostics");
    let said = said.iter().find(|said| said["code"] == "FG6036");
    let cause = said.and_then(|said| said["cause"].as_str()).expect("why");
    super::whole::assert_hint(cause, file.trim_matches('`'));
    for part in [file, &format!("runs `{CHECK}` fresh")] {
        assert!(cause.contains(part), "{part}: {cause}");
    }
}

/// A green run of both that starts `app.unit`.
#[track_caller]
fn green_and_fresh(project: &Project) -> Value {
    let before = project.ran();
    let (report, exit) = both(project);
    assert_eq!((exit, project.ran()), (0, before + 1), "{report}");
    report
}

#[track_caller]
fn green_and_reused(project: &Project) {
    let before = project.ran();
    let (report, exit) = both(project);
    assert_eq!((exit, project.ran()), (0, before), "{report}");
    assert!(!target(&report, CHECK)["reused"].is_null(), "{report}");
}

#[test]
fn a_target_answered_before_another_one_wrote_its_files_is_no_pass() {
    let project = project(&checks(""), "echo x > out/made\n");
    project.fresh_once("the first run");
    taken_back(&project, "`out/made`");
    // The files are again as they were, and the deleted pass does not answer for them once more.
    fs::remove_file(project.root().join("out/made")).expect("removed");
    green_and_fresh(&project);

    project.write("write", "true\n");
    project.fresh_once("the writer writes nothing now");
    green_and_reused(&project);
    // A folder for temporary files is no input, at the second look as at the first one.
    let temp = tempfile::tempdir().expect("a folder");
    let before = project.ran();
    let mut command = project.sample.kept_command();
    command.args(["run", "--json", WRITER, CHECK]);
    let out = command.env("TMPDIR", temp.path()).output();
    let (report, exit) = document(&out.expect("the binary runs"));
    assert_eq!((exit, project.ran()), (0, before), "{report}");
}

/// The writer ends before the other starts, so the files stand still while that one runs. A pass stored then
/// would answer the next run, and the writer would move its files again.
#[test]
fn a_file_that_each_run_writes_takes_back_one_pass_and_no_more() {
    let project = project(&checks("    parallel: true\n"), "echo x >> out/lines\n");
    project.sample.machine("cpu=1 memory=1GiB");
    green_and_fresh(&project);
    taken_back(&project, "`out/lines`");
    let home = fastgate_store::Home::open(&fastgate_store::Located {
        path: project.sample.home.path().join("fastgate"),
        source: fastgate_store::Source::Variable,
    })
    .unwrap();
    for _ in 0..3 {
        // The longer target starts first. Make the writer the longer one in
        // the fixture history so host timing noise cannot reverse the test.
        fastgate_analytics::Store::open(&home)
            .unwrap()
            .batch(|tx| {
                tx.execute(
                    "UPDATE target_run SET wall_ns = 60000000000 WHERE target = ?1",
                    [WRITER],
                )?;
                Ok(())
            })
            .unwrap();
        let report = green_and_fresh(&project);
        assert!(
            why(&report).contains("`out/lines` changed after the run began"),
            "{}",
            why(&report)
        );
    }

    project.write("write", "true\n");
    green_and_fresh(&project);
    green_and_reused(&project);
}

#[cfg(target_os = "linux")]
#[test]
fn a_busy_trace_writer_cannot_revoke_a_reused_target_at_the_final_look() {
    use fastgate_base::fs::flock::{FileLock, open_lock_file};
    let project = project(&checks(""), "true\n");
    project.fresh("the first pass");
    let root = project.sample.home.path().join("fastgate/cache");
    let lock = super::check_reads::files(&root)
        .into_keys()
        .find(|path| path.ends_with("/.ignored.lock"))
        .expect("writer lock");
    let held = FileLock::try_exclusive(open_lock_file(&root.join(lock)).unwrap()).unwrap();
    green_and_reused(&project);
    drop(held);
    project.reused("the last look left the pass intact");
}

#[test]
fn taking_back_a_pass_does_not_show_a_protected_ignored_name() {
    let project = project(&checks(""), ": > out/.env.private-moved\n");
    project.fresh_once("before the second target writes");
    let (report, exit) = both(&project);
    assert_eq!(exit, 3, "{report}");
    let text = report.to_string();
    assert!(text.contains("FG6036"));
    assert!(!text.contains("private-moved"));
    assert!(text.contains("protected"));
}

#[test]
fn an_interrupt_withholds_a_pass_the_writer_could_have_invalidated() {
    use crate::common::interrupt::interrupt_when_ready;

    let other = "  other: { type: test, run: ['true'], reuse: false }\n";
    let project = project(
        &format!("{}{other}", checks("")),
        "echo x > out/made\nexec sleep 600\n",
    );
    project.sample.machine("cpu=1");
    project.fresh_once("warm the reader");
    let before = project.ran();
    let out = interrupt_when_ready(
        project
            .sample
            .kept_command()
            .args(["run", "--json", CHECK, "app.other", WRITER]),
        &project.root().join("out/made"),
    );
    let (report, exit) = document(&out);
    assert_eq!(exit, 130, "{report}");
    assert_eq!(project.ran(), before, "the reader did not reuse: {report}");
    assert_eq!(target(&report, WRITER)["state"], "stopped", "{report}");
    let t = target(&report, CHECK);
    assert_eq!(t["state"], "unjudged", "{report}");
    assert!(t["reused"].is_null(), "{report}");
    assert_eq!(target(&report, "app.other")["status"], "passed", "{report}");
    assert_eq!(report["cases"]["passed"], 1, "{report}");
}

#[test]
fn fg6036_names_the_changed_file_and_its_known_writer() {
    // 1. Writer declares `writes: ['out/**']` and `reuse: false` -> FG6036 error names both file and writer.
    let app = format!("{}    writes: ['out/**']\n", checks(""));
    let project = project(&app, "echo x > out/made\n");
    project.fresh_once("warm reader");
    let (report, exit) = both(&project);
    assert_eq!(exit, 3, "{report}");
    let said = report["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .find(|d| d["code"] == "FG6036")
        .and_then(|d| d["cause"].as_str())
        .expect("FG6036 cause");
    assert!(said.contains("`out/made`"), "{said}");
    assert!(said.contains("written by `app.writer`"), "{said}");

    // 2. Cacheable writer runs fresh once and triggers a last round -> FG6036 warning ALSO names file and writer.
    let cacheable = format!(
        "{}  writer:\n    type: test\n    run: [sh, write]\n    reads: [write]\n    writes: ['out/**']\n",
        CUSTOM.replace("reads: []", "reads: ['out/**']")
    );
    let project2 = super::whole::Project::custom(&cacheable);
    project2.write(".gitignore", "out/\n");
    project2.write("out/kept", "one");
    project2.write("write", "echo once > out/made\n");
    crate::common::commit(project2.root(), "cacheable writer");
    project2.fresh_once("warm reader");
    let (report2, exit2) = both(&project2);
    assert_eq!(exit2, 0, "{report2}");
    let warn = report2["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .find(|d| d["code"] == "FG6036" && d["severity"] == "warning")
        .and_then(|d| d["cause"].as_str())
        .expect("FG6036 warning");
    assert!(warn.contains("`out/made`"), "{warn}");
    assert!(warn.contains("written by `app.writer`"), "{warn}");
}

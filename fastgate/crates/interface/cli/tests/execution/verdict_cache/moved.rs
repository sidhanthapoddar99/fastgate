//! A target that its stored pass answered, and another target of the same run that then writes what
//! the first one reads. The run ends without a result for the first, and the next runs end green.

use super::whole::{COMMAND, Project, why};
use crate::common::{document, target};
use serde_json::Value;
use std::fs;

/// The project includes `out` even though Git and the default filters ignore it.
fn writer(extra: &str) -> String {
    format!(
        "[target.writer]\nrunner = 'command'\ncommand = ['sh', 'write']\n\
         cache-inputs = 'never'\n{extra}"
    )
}

fn project(config: &str, write: &str) -> Project {
    let project = Project::command(&format!("include = ['out/**']\n{config}"));
    project.write(".gitignore", "out/\n");
    project.write("out/kept", "one");
    project.write("write", write);
    project
}

/// One run of both targets, and its exit.
fn both(project: &Project) -> (Value, i32) {
    let mut command = project.sample.kept_command();
    let out = command.args(["run", "--json", "writer", "t"]).output();
    document(&out.expect("the binary runs"))
}

/// A run whose writer moved the files of the answered `t`.
#[track_caller]
fn taken_back(project: &Project, file: &str) {
    let (report, exit) = both(project);
    assert_eq!(exit, 3, "{report}");
    assert_eq!(target(&report, "writer")["status"], "passed", "{report}");
    assert_ne!(target(&report, "t")["status"], "passed", "{report}");
    let said = report["diagnostics"].as_array().expect("diagnostics");
    let said = said.iter().find(|said| said["code"] == "FG6036");
    let cause = said.and_then(|said| said["cause"].as_str()).expect("why");
    super::whole::assert_hint(cause, file.trim_matches('`'));
    for part in [file, "runs `t` fresh"] {
        assert!(cause.contains(part), "{part}: {cause}");
    }
}

/// A green run of both that starts `t`.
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
    assert!(!target(&report, "t")["reused"].is_null(), "{report}");
}

#[test]
fn a_target_answered_before_another_one_wrote_its_files_is_no_pass() {
    let config = format!("{COMMAND}{}", writer(""));
    let project = project(&config, "echo x > out/made\n");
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
    command.args(["run", "--json", "writer", "t"]);
    let out = command.env("TMPDIR", temp.path()).output();
    let (report, exit) = document(&out.expect("the binary runs"));
    assert_eq!((exit, project.ran()), (0, before), "{report}");
}

/// The writer ends before `t` starts, so the files stand still while `t` runs. A pass stored then
/// would answer the next run, and the writer would move its files again.
#[test]
fn a_file_that_each_run_writes_takes_back_one_pass_and_no_more() {
    let machine = "[machine]\ncpu = '1'\nmemory = '1GiB'\n";
    let wide = "parallel = true\n";
    let config = format!("{machine}{COMMAND}{wide}{}", writer(wide));
    let project = project(&config, "echo x >> out/lines\n");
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
                    "UPDATE target_run SET wall_ns = 60000000000 WHERE target = 'writer'",
                    [],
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
    let project = project(&format!("{COMMAND}{}", writer("")), "true\n");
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
    let project = project(
        &format!("{COMMAND}{}", writer("")),
        ": > out/.env.private-moved\n",
    );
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
    interrupted_writer(COMMAND, "");
}

#[test]
fn a_forced_stop_withholds_a_reused_part_after_the_writer_changed_its_input() {
    let split = "[target.t]\nrunner='parts'\nparts=['piece']\n\
                 [target.piece]\nselection='opt-in'\nrunner='command'\ncommand=['sh','note']\n";
    let row = interrupted_writer(split, "trap '' TERM");
    assert_eq!(row["parts"][0]["state"], "unjudged", "{row}");
}

fn interrupted_writer(targets: &str, setup: &str) -> Value {
    use crate::common::interrupt::interrupt_when_ready;

    let config = format!(
        "[machine]\ncpu='1'\n{targets}[target.other]\nrunner='command'\n\
         command=['true']\ncache-inputs='never'\n{}",
        writer("")
    );
    let project = project(
        &config,
        &format!("{setup}\necho x > out/made\nexec sleep 600\n"),
    );
    project.fresh_once("warm the reader");
    let before = project.ran();
    let out = interrupt_when_ready(
        project
            .sample
            .kept_command()
            .args(["run", "--json", "t", "other", "writer"]),
        &project.root().join("out/made"),
    );
    let (report, exit) = document(&out);
    assert_eq!(exit, 130, "{report}");
    assert_eq!(project.ran(), before, "the reader did not reuse: {report}");
    assert_eq!(target(&report, "writer")["state"], "stopped", "{report}");
    let t = target(&report, "t");
    assert_eq!(t["state"], "unjudged", "{report}");
    assert!(t["reused"].is_null(), "{report}");
    assert_eq!(target(&report, "other")["status"], "passed", "{report}");
    assert_eq!(report["cases"]["passed"], 1, "{report}");
    t.clone()
}

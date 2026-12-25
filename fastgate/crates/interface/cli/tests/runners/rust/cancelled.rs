//! A run stopped before its report still keeps each failure that already ended.

use super::project;
use crate::common::{self, fixture, interrupt};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

const SOURCE: &str = r#"
#[test]
fn fails() {
    println!("fixture stdout before the stop");
    eprintln!("fixture stderr before the stop");
    panic!("fixture cause before the stop");
}

#[test]
fn parks() {
    loop {
        std::thread::park();
    }
}
"#;

#[test]
fn a_stopped_run_keeps_each_ended_failure_and_never_passes() {
    let sample = project(SOURCE);
    let home = sample.home.path().join("fastgate");
    let (mut command, _runtime) = fixture::command(sample.dir.path(), &home);
    command
        .args(["run", "--no-fail-fast", "rust.unit", "--json"])
        .env(common::LIGHT_JOBS.0, common::LIGHT_JOBS.1);
    // The stop comes only after the run's own log has seen the failed case end.
    let out = interrupt::interrupt_when(&mut command, || {
        run_logs(&home)
            .iter()
            .filter_map(|path| fs::read_to_string(path).ok())
            .any(|log| failure_cause(&log).is_some())
    });
    assert_eq!(common::code(&out), 130, "{}", common::stdout(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).expect("one JSON report");
    assert_eq!(doc["ok"], false, "{doc}");
    assert_ne!(doc["verdict"]["state"], "green", "{doc}");

    let [path] = run_logs(&home).try_into().expect("one run's log");
    let log = fs::read_to_string(&path).expect("run.log");
    let cause = failure_cause(&log).expect("the failed case's cause");
    assert!(cause.contains("fixture cause before the stop"), "{log}");
    let target = target_log(&path);
    assert!(
        log.contains(&format!("  log: {}", target.display())),
        "{log}"
    );
    let kept = fs::read_to_string(&target).expect("the check's log");
    for marker in [
        "fixture cause before the stop",
        "fixture stdout before the stop",
        "fixture stderr before the stop",
    ] {
        assert!(kept.contains(marker), "missing {marker:?} in {kept}");
    }
}

/// The `run.log` of every run under the fixture home's runs.
fn run_logs(home: &Path) -> Vec<PathBuf> {
    let Ok(projects) = fs::read_dir(home.join("logs")) else {
        return Vec::new();
    };
    projects
        .flatten()
        .flat_map(|project| {
            fs::read_dir(project.path().join("logs"))
                .into_iter()
                .flatten()
                .flatten()
                .map(|run| run.path().join("run.log"))
                .filter(|log| log.is_file())
        })
        .collect()
}

/// The cause line the run's log gives the failed case, after its `FAIL` line.
fn failure_cause(log: &str) -> Option<&str> {
    let mut lines = log
        .lines()
        .skip_while(|line| !(line.contains(" FAIL ") && line.contains("fails")));
    lines.next()?;
    lines.next().filter(|line| line.contains('✗'))
}

/// The logs of a run's checks sit in the project's runs folder under the run's ID, beside `logs/`.
fn target_log(run_log: &Path) -> PathBuf {
    let run = run_log.parent().expect("the run's log folder");
    let id = run.file_name().expect("the run's ID");
    let project = run
        .parent()
        .and_then(Path::parent)
        .expect("the project's runs");
    project.join(id).join("rust.unit.log")
}

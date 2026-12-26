//! Recovery after a killed run, a lingering child or a broken graph.

use super::red_ends;
use super::untold::{home, run, run_at};
use super::whole::{CHECK, CUSTOM, Project};
use crate::common::interrupt::kill_every_fastgate;
use crate::common::{FIXED_QUEUE, SHORT_RETIREMENT, target};
use serde_json::Value;
use std::fs;
use std::os::unix::{fs::PermissionsExt, process::ExitStatusExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[test]
fn a_killed_run_takes_the_older_green_away_and_the_next_run_can_store_a_result() {
    let mut project = Project::custom(&format!("{CUSTOM}    parallel: false\n"));
    project.sample.machine("cpu=4 memory=2GiB");
    project.capacity = Some(FIXED_QUEUE);
    project.write(".git/hold", "");
    let mut held = project.sample.kept_command();
    held.envs(project.capacity).args(["run", CHECK]);
    held.env("FG_TEST_DRAW_SAMPLES", project.git.join("draw"));
    let said_by_it = project.sample.home.path().join("held");
    let out = fs::File::create(&said_by_it).expect("a file");
    held.stdout(out.try_clone().expect("the file")).stderr(out);
    let mut held = held.spawn().expect("the binary starts");
    let until = Instant::now() + Duration::from_mins(2);
    while !project.git.join("ready").is_file() {
        let running = held.try_wait().expect("its state").is_none();
        let out = || fs::read_to_string(&said_by_it).unwrap_or_default();
        assert!(running && Instant::now() < until, "never ran: {}", out());
        std::thread::sleep(Duration::from_millis(20));
    }
    fs::remove_file(project.git.join("hold")).expect("removed");
    for _ in 0..2 {
        let beside = run(&project, &[], 0);
        assert!(target(&beside, CHECK)["reused"].is_null(), "{beside}");
    }

    kill_every_fastgate(&project.sample);
    assert_eq!(held.wait().expect("its end").signal(), Some(9));
    project.write(".git/release", "");
    let next = run(&project, &[], 0);
    assert!(target(&next, CHECK)["reused"].is_null(), "{next}");
    let last = run(&project, &[], 0);
    assert!(!target(&last, CHECK)["reused"].is_null(), "{last}");
}

/// It may still write what the test rests on.
#[test]
fn a_run_whose_program_goes_on_after_it_leaves_no_result() {
    let mut project = Project::custom(CUSTOM);
    project.capacity = Some(SHORT_RETIREMENT);
    let note = fs::read_to_string(project.root().join("note")).expect("the script");
    let goes_on = "[ ! -e 'GIT/child' ] || (setsid sleep 60 > /dev/null 2>&1 &)\n";
    project.write("note", &format!("{note}{goes_on}"));
    project.write(".git/child", "");
    run(&project, &[], 3);
    fs::remove_file(project.git.join("child")).expect("removed");
    let next = run(&project, &[], 0);
    assert!(target(&next, CHECK)["reused"].is_null(), "{next}");
}

/// The folder of the project's graph in `home`.
fn graph_of(home: &Path, project: &Project) -> PathBuf {
    let all = fs::read_dir(home.join("run-graphs")).expect("the graphs");
    let mut all = all.map(|entry| entry.expect("a graph").path());
    let git = fs::canonicalize(&project.git).expect("a path");
    let is_its = |graph: &PathBuf| {
        let note = fs::read(graph.join("place.json")).expect("a note");
        let note: Value = serde_json::from_slice(&note).expect("JSON");
        note["git_dir"] == git.to_str().expect("a plain path")
    };
    all.find(is_its).expect("its graph")
}

/// Every line about trouble with a graph that a run left below `folder`.
fn lines(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).expect("a folder") {
        let entry = entry.expect("an entry");
        if entry.file_type().expect("its kind").is_dir() {
            found.extend(lines(&entry.path()));
        } else if entry.file_name() == "run-graph.log" {
            let text = fs::read_to_string(entry.path()).expect("a log");
            found.extend(text.lines().map(str::to_owned));
        }
    }
    found
}

/// A way to break a graph, what the next run says of the check, and in how many lines.
type Way = (&'static str, fn(&Path), usize);

const WAYS: [Way; 3] = [
    (
        "broken",
        |graph| {
            let log = graph.join("1-00000001.log");
            let mut bytes = fs::read(&log).expect("a log");
            bytes[..64].iter_mut().for_each(|byte| *byte ^= 0x55);
            fs::write(&log, bytes).expect("written");
        },
        1,
    ),
    (
        "gone",
        |graph| fs::remove_dir_all(graph).expect("removed"),
        0,
    ),
    (
        "shut",
        |graph| {
            let nobody = fs::Permissions::from_mode(0o000);
            fs::set_permissions(graph.join("1-00000001.log"), nobody).expect("shut");
        },
        1,
    ),
];

/// Nothing stops a run, and only the project whose graph it is loses what the graph held.
#[test]
fn a_broken_or_missing_graph_costs_its_own_project_the_history_and_nobody_a_run() {
    for (what, breaks, told) in WAYS {
        let (project, other) = (Project::custom(CUSTOM), Project::custom(CUSTOM));
        let home = home(&project);
        for of in [&project, &other] {
            run_at(&home, of, &[], 0);
        }
        let graph = graph_of(&home, &project);
        breaks(&graph);
        let next = run_at(&home, &project, &[], 0);
        assert!(target(&next, CHECK)["reused"].is_null(), "{what}: {next}");
        let logs = home.join("logs");
        assert_eq!(lines(&logs).len(), told, "{what}: {:?}", lines(&logs));
        let beside = run_at(&home, &other, &[], 0);
        assert!(
            !target(&beside, CHECK)["reused"].is_null(),
            "{what}: {beside}"
        );
        project.write("data/input.txt", "two");
        run_at(&home, &project, &[], 0);
        assert_eq!(graph.join("1-spoiled").is_dir(), told == 1, "{what}");
        let again = run_at(&home, &project, &[], 0);
        assert!(
            !target(&again, CHECK)["reused"].is_null(),
            "{what}: {again}"
        );
        assert_eq!(lines(&logs).len(), told, "{what}: {:?}", lines(&logs));
    }
}

/// A check can fail even when the graph's log is unreadable.
#[test]
fn a_failure_while_the_log_is_shut_leaves_no_green_when_it_reopens() {
    let project = red_ends::project(CUSTOM);
    project.fresh_once("before the failure");
    let log = graph_of(&home(&project), &project).join("1-00000001.log");
    let permissions = log.metadata().unwrap().permissions();
    fs::set_permissions(&log, fs::Permissions::from_mode(0o000)).unwrap();
    red_ends::run(&project, &["--no-cache", CHECK], &["fail"], 1);
    let old = log.parent().unwrap().join("1-spoiled/1-00000001.log");
    fs::set_permissions(if log.exists() { log } else { old }, permissions).unwrap();
    project.fresh_once("the log is readable again");
}

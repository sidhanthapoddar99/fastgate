//! The stored run graph on a bad day: a run is killed, a program outlives its run, or somebody breaks
//! the file. The passes decide alone, so each case looks at what the graph would have done.

use super::untold::{compared, home, run, run_at};
use super::whole::{CHECK, CUSTOM, Project};
use crate::common::interrupt::kill_every_fastgate;
use crate::common::{FIXED_QUEUE, SHORT_RETIREMENT, document, target};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::{fs::PermissionsExt, process::ExitStatusExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const NOT_ENDED: &str = "another run of this work has not ended yet";

fn said(result: &str, why: &str) -> (String, String) {
    (result.to_owned(), why.to_owned())
}

/// What `fastgate analyze graph` counts for the reason `why`.
fn counted(project: &Project, why: &str) -> Option<Value> {
    let mut command = project.sample.kept_command();
    command.args(["analyze", "graph", "--json"]);
    let (told, _) = document(&command.output().expect("the binary runs"));
    let reasons = told["graph"]["reasons"].as_array().expect("reasons");
    let of = reasons.iter().find(|of| of["why"] == why)?;
    Some(json!([of["result"], of["times"]]))
}

/// The green of another run, which began while the killed one still ran, answers no more. The next one
/// does, so the check is compared again.
#[test]
fn a_killed_run_takes_the_older_green_away_and_the_next_run_is_compared_again() {
    let mut project = Project::custom(&format!("{CUSTOM}    parallel: false\n"));
    // Tests beside mode comparing the graph against old pass reuse while another run is open.
    project.sample.run_graph("beside");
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
    for reused in [false, true] {
        let beside = run(&project, &[], 0);
        let cache = &target(&beside, CHECK)["reused"];
        assert_eq!(!cache.is_null(), reused, "{beside}");
        assert_eq!(
            compared(&beside),
            said("not_compared", NOT_ENDED),
            "{beside}"
        );
    }
    let twice = json!(["not_compared", 2]);
    assert_eq!(counted(&project, NOT_ENDED), Some(twice));

    kill_every_fastgate(&project.sample);
    assert_eq!(held.wait().expect("its end").signal(), Some(9));
    project.write(".git/release", "");
    let lost = "this work failed, or its run was lost, since its last green";
    let next = run(&project, &[], 0);
    assert_eq!(compared(&next), said("both_run", lost), "{next}");
    let last = run(&project, &[], 0);
    assert_eq!(compared(&last), said("both_reuse", ""), "{last}");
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
    let none = "this work failed or its run was lost, and it has no result since";
    assert_eq!(compared(&next), said("both_run", none), "{next}");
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
type Way = (&'static str, fn(&Path), (&'static str, &'static str), usize);

const WAYS: [Way; 3] = [
    (
        "broken",
        |graph| {
            let log = graph.join("1-00000001.log");
            let mut bytes = fs::read(&log).expect("a log");
            bytes[..64].iter_mut().for_each(|byte| *byte ^= 0x55);
            fs::write(&log, bytes).expect("written");
        },
        ("only_passes_reuse", "it holds no result of this work"),
        1,
    ),
    (
        "gone",
        |graph| fs::remove_dir_all(graph).expect("removed"),
        ("only_passes_reuse", "there is no run graph yet"),
        0,
    ),
    (
        "shut",
        |graph| {
            let nobody = fs::Permissions::from_mode(0o000);
            fs::set_permissions(graph.join("1-00000001.log"), nobody).expect("shut");
        },
        ("not_compared", ""),
        1,
    ),
];

/// Nothing stops a run, and only the project whose graph it is loses what the graph held.
#[test]
fn a_broken_or_missing_graph_costs_its_own_project_the_history_and_nobody_a_run() {
    for (what, breaks, (result, why), told) in WAYS {
        let (project, other) = (Project::custom(CUSTOM), Project::custom(CUSTOM));
        // Tests beside mode where old passes still reuse when the graph is broken or missing.
        project.sample.run_graph("beside");
        let home = home(&project);
        for of in [&project, &other] {
            run_at(&home, of, &[], 0);
        }
        let graph = graph_of(&home, &project);
        breaks(&graph);
        let next = run_at(&home, &project, &[], 0);
        assert!(!target(&next, CHECK)["reused"].is_null(), "{what}: {next}");
        let logs = home.join("logs");
        assert_eq!(lines(&logs).len(), told, "{what}: {:?}", lines(&logs));
        let beside = run_at(&home, &other, &[], 0);
        assert_eq!(
            compared(&beside),
            said("both_reuse", ""),
            "{what}: {beside}"
        );
        assert_eq!(compared(&next).0, result, "{what}: {next}");
        project.write("data/input.txt", "two");
        run_at(&home, &project, &[], 0);
        if why.is_empty() {
            continue;
        }
        assert_eq!(compared(&next).1, why, "{what}: {next}");
        assert_eq!(graph.join("1-spoiled").is_dir(), told == 1, "{what}");
        let again = run_at(&home, &project, &[], 0);
        assert_eq!(compared(&again), said("both_reuse", ""), "{what}: {again}");
        assert_eq!(lines(&logs).len(), told, "{what}: {:?}", lines(&logs));
    }
}

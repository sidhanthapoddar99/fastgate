//! What ends a result of the run graph although nobody told the graph of it. The marks beside the
//! passes tell of it, and the graph must then answer as little as they do.

use super::whole::{CHECK, CUSTOM, NOTE, Project, own};
use crate::common::{digest, document, target};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const ENDED: &str = "a failure or a start since its result, or an end of all results of its \
                     target, is marked";

/// A suite that is red while `GIT/red` is there, and has one case more while `GIT/more` is there. Its
/// pass and its row in the graph both answer.
fn suite() -> Project {
    suite_beside("", "")
}

/// The same with `others` as further checks, and with `machine` in the settings of the machine.
fn suite_beside(others: &str, machine: &str) -> Project {
    const SCRIPT: &str = "red=''; more=''\n\
        [ ! -e 'GIT/red' ] || red='<failure/>'\n\
        [ ! -e 'GIT/more' ] || more='<testcase classname=\"c\" name=\"b\" time=\"0\"/>'\n\
        a=\"<testcase classname='c' name='a' time='0'>$red</testcase>\"\n\
        echo \"<testsuite>$a$more</testsuite>\" > \"$FASTGATE_JUNIT\"\n\
        [ -z \"$red\" ]\n";
    let project = Project::custom(&format!("{CUSTOM}    report: junit\n{others}"));
    let (settings, before) = settings(&project);
    fs::write(settings, before + machine).expect("the config");
    project.write("note", &format!("{NOTE}{SCRIPT}"));
    run(&project, &[], 0);
    assert_eq!(compared(&run(&project, &[], 0)).0, "both_reuse");
    project
}

#[track_caller]
pub(super) fn run(project: &Project, args: &[&str], exit: i32) -> Value {
    run_at(&home(project), project, args, exit)
}

/// The same with another home.
#[track_caller]
pub(super) fn run_at(home: &Path, project: &Project, args: &[&str], exit: i32) -> Value {
    let mut command = project.sample.kept_command();
    command.envs(project.capacity).env("FASTGATE_HOME", home);
    command.args(["run", "--json", project.check]).args(args);
    command.env("FG_TEST_DRAW_SAMPLES", project.git.join("draw"));
    let (report, ended) = document(&command.output().expect("the binary runs"));
    assert_eq!(ended, exit, "{report}");
    report
}

/// What the graph would have done, and why.
pub(super) fn compared(report: &Value) -> (String, String) {
    compared_in(own(report))
}

fn compared_of(report: &Value, name: &str) -> (String, String) {
    compared_in(target(report, name))
}

fn compared_in(row: &Value) -> (String, String) {
    let graph = &row["cache"]["graph"];
    let text = |field: &str| graph[field].as_str().unwrap_or_default().to_owned();
    (text("result"), text("why"))
}

pub(super) fn home(project: &Project) -> PathBuf {
    project.sample.home.path().join("fastgate")
}

/// The file of the machine's settings, and what it says.
fn settings(project: &Project) -> (PathBuf, String) {
    let file = home(project).join("fastgate.yaml");
    let text = fs::read_to_string(&file).expect("the config");
    (file, text)
}

/// Does `work` while no graph can be opened, so only the passes learn of it.
fn untold(project: &Project, work: impl FnOnce()) {
    let (graphs, away) = (home(project).join("run-graphs"), home(project).join("away"));
    fs::rename(&graphs, &away).expect("moved away");
    fs::write(&graphs, "in the way").expect("a file");
    work();
    fs::remove_file(&graphs).expect("removed");
    fs::rename(&away, &graphs).expect("put back");
}

fn red(project: &Project) {
    project.write(".git/red", "");
    let report = run(project, &["--no-cache"], 1);
    assert_eq!(target(&report, CHECK)["status"], "failed", "{report}");
    fs::remove_file(project.git.join("red")).expect("removed");
}

/// The store of the project's passes.
fn passes(project: &Project) -> PathBuf {
    let cache = home(project).join("cache");
    let mut all = fs::read_dir(cache).expect("the cache").map(|entry| {
        let entry = entry.expect("a project").path();
        entry.join("results/ordinary-v2")
    });
    all.find(|store| store.is_dir()).expect("a store")
}

#[test]
fn a_red_that_the_graph_was_not_told_of_ends_its_older_green() {
    type Way = fn(&Project);
    let ways: [(&str, Way); 2] = [
        ("the graph could not be written", |project| {
            untold(project, || red(project));
        }),
        // What is left to do on a full disk is to delete files: the passes of the target and the era.
        ("neither could be written", |project| {
            for entry in fs::read_dir(passes(project)).expect("the store") {
                let path = entry.expect("a file").path();
                let name = path.file_name().expect("a name").to_string_lossy();
                if name.starts_with("pass-") || name == "era" {
                    fs::remove_file(&path).expect("removed");
                }
            }
        }),
    ];
    for (what, end) in ways {
        let project = suite();
        end(&project);
        let next = run(&project, &[], 0);
        assert!(target(&next, CHECK)["reused"].is_null(), "{what}: {next}");
        let both_run = ("both_run".to_owned(), ENDED.to_owned());
        assert_eq!(compared(&next), both_run, "{what}: {next}");
        let last = run(&project, &[], 0);
        assert_eq!(compared(&last).0, "both_reuse", "{what}: {last}");
    }
}

/// The switch is in the machine's config, and that whole file is part of each key. Whatever a run
/// without a graph found is therefore of other work, and the graph says no more than the passes do.
#[test]
fn a_red_while_the_graph_was_off_counts_for_the_graph_as_it_does_for_the_passes() {
    let project = suite();
    let (config, before) = settings(&project);
    fs::write(&config, format!("{before}run-graph: 'off'\n")).expect("the config");
    red(&project);
    fs::write(&config, before).expect("the config");
    let next = run(&project, &[], 0);
    let same = match target(&next, CHECK)["reused"].is_null() {
        true => "both_run",
        false => "both_reuse",
    };
    assert_eq!(compared(&next).0, same, "{next}");
}

/// A fresh run contradicts the pass, once because one reuse in a hundred is checked and once because
/// a person asked for the check. No result from before may answer then, also over other files, and the
/// one of the next run does.
#[test]
fn a_pass_that_was_wrong_ends_the_results_from_before_it_and_not_the_next_one() {
    for args in [&[][..], &["--cache-shadow"]] {
        for told in [true, false] {
            let project = suite();
            if !told {
                // Tests beside mode sampling via old passes while the graph cannot be opened.
                project.sample.run_graph("beside");
            }
            project.write("data/input.txt", "two");
            run(&project, &[], 0);
            for name in ["more", "draw"] {
                project.write(&format!(".git/{name}"), "");
            }
            let contradict = || {
                let said = run(&project, args, 0);
                assert!(said["diagnostics"].to_string().contains("FG6037"), "{said}");
            };
            match told {
                true => contradict(),
                false => untold(&project, contradict),
            }
            fs::remove_file(project.git.join("draw")).expect("removed");
            for files in ["two", "one"] {
                project.write("data/input.txt", files);
                let next = run(&project, &[], 0);
                let what = format!("{args:?} {told} {files}: {next}");
                assert_eq!(compared(&next).0, "both_run", "{what}");
                for _ in 0..2 {
                    let last = run(&project, &[], 0);
                    assert_eq!(compared(&last).0, "both_reuse", "{what}, {last}");
                }
            }
        }
    }
}

/// Another suite over the same files.
const OTHER: &str = "app.other";

/// The check, [`OTHER`] beside it, and room for the passes of both.
fn two_suites() -> Project {
    let other = "  other:\n    type: test\n    run: [sh, note]\n    reads: []\n    report: junit\n";
    suite_beside(other, "retention:\n  max-pass-bytes: 200000\n")
}

/// The files of the passes of the check and nothing else.
fn passes_of_it(project: &Project) -> Vec<PathBuf> {
    let store = fs::read_dir(passes(project)).expect("the store");
    let files = store.map(|entry| entry.expect("a file").path());
    let is_one = |path: &PathBuf| {
        let name = path.file_name().expect("a name").to_string_lossy();
        let text = || String::from_utf8_lossy(&fs::read(path).expect("read")).into_owned();
        name.starts_with("pass-") && text().contains(&format!("\"target\":\"{CHECK}\""))
    };
    files.filter(is_one).collect()
}

/// What fastgate 0.7 leaves of the check when a fresh run contradicts one of its passes, as `doubted`, or
/// when its files moved, as `moved`: no pass, one file beside them and no mark.
fn taken_back_by_an_older_version(project: &Project, kind: &str) {
    for pass in passes_of_it(project) {
        fs::remove_file(pass).expect("removed");
    }
    let file = passes(project).join(format!("{kind}-{}", digest(CHECK.as_bytes())));
    let new = file.with_extension("new");
    fs::write(&new, "").expect("written");
    fs::rename(new, file).expect("in its place");
}

/// The older version can have found it over other files than those of today. The target beside it
/// keeps its results.
#[test]
fn an_older_version_that_deletes_all_passes_of_a_target_ends_its_results() {
    for kind in ["doubted", "moved"] {
        let project = two_suites();
        run(&project, &[OTHER], 0);
        for time in ["once", "a month later"] {
            taken_back_by_an_older_version(&project, kind);
            let next = run(&project, &[OTHER], 0);
            let both_run = ("both_run".to_owned(), ENDED.to_owned());
            assert_eq!(compared(&next), both_run, "{kind} {time}: {next}");
            assert_eq!(compared_of(&next, OTHER).0, "both_reuse", "{kind}: {next}");
            let last = run(&project, &[], 0);
            assert_eq!(compared(&last).0, "both_reuse", "{kind} {time}: {last}");
        }
        // A run that began before it proves nothing after it.
        project.write("data/input.txt", "two");
        project.run_held(|project| taken_back_by_an_older_version(project, kind));
        let next = project.run_in(project.root());
        assert_ne!(compared(&next).0, "both_reuse", "{kind}: {next}");
        assert_eq!(compared(&next).1, ENDED, "{kind}: {next}");
    }
}

/// A clean-up takes passes away and says nothing against them. The target that lost its pass runs,
/// and the one beside it still answers, by its pass and by the graph.
#[test]
fn a_clean_up_makes_no_other_target_run() {
    type Way = fn(&Project);
    let ways: [(&str, Way); 2] = [
        ("for room, after a run", |project| {
            run(project, &[OTHER], 0);
        }),
        ("by a person", |project| {
            let mut command = project.sample.kept_command();
            let out = command.args(["cache", "prune", "--apply"]).output();
            assert!(out.expect("the binary runs").status.success());
        }),
    ];
    for (what, clean_up) in ways {
        let project = two_suites();
        // Tests beside mode: pruning ordinary-v2 passes makes passes rerun while the graph would reuse.
        project.sample.run_graph("beside");
        run(&project, &[OTHER], 0);
        // The oldest goes first: the pass of the check, and then one that makes the room.
        let old = |path: &Path, hours: u64| {
            let then = SystemTime::now() - Duration::from_secs(hours * 3600);
            let file = fs::File::options().append(true).open(path).expect("open");
            file.set_modified(then).expect("a time");
        };
        let large = passes(&project).join(format!("pass-{}.json", "a".repeat(64)));
        fs::write(&large, vec![b' '; 199_000]).expect("written");
        old(&large, 1);
        let passed = passes_of_it(&project);
        assert!(!passed.is_empty(), "{what}");
        for pass in passed {
            old(&pass, 2);
        }
        fs::write(passes(&project).join(".passes.size"), "damaged").expect("written");
        clean_up(&project);
        assert_eq!(passes_of_it(&project), Vec::<PathBuf>::new(), "{what}");
        let next = run(&project, &[OTHER], 0);
        assert!(target(&next, CHECK)["reused"].is_null(), "{what}: {next}");
        assert_eq!(compared(&next).0, "only_graph_reuses", "{what}: {next}");
        assert_eq!(compared_of(&next, OTHER).0, "both_reuse", "{what}: {next}");
    }
}

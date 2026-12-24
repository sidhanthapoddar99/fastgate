//! What ends a result of the run graph although nobody told the graph of it. The marks beside the
//! passes tell of it, and the graph must then answer as little as they do.

use super::whole::{COMMAND, NOTE, Project};
use crate::common::{document, target};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

const ENDED: &str = "a failure or a start since its result, or an end of all results of its \
                     target, is marked";

/// A suite that is red while `GIT/red` is there, and has one case more while `GIT/more` is there. Its
/// pass and its row in the graph both answer.
fn suite() -> Project {
    const SCRIPT: &str = "red=''; more=''\n\
        [ ! -e 'GIT/red' ] || red='<failure/>'\n\
        [ ! -e 'GIT/more' ] || more='<testcase classname=\"c\" name=\"b\" time=\"0\"/>'\n\
        a=\"<testcase classname='c' name='a' time='0'>$red</testcase>\"\n\
        echo \"<testsuite>$a$more</testsuite>\" > \"$FASTGATE_JUNIT\"\n\
        [ -z \"$red\" ]\n";
    let project = Project::command(&format!("{COMMAND}junit = true\n"));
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
    command.args(["run", "--json", "t"]).args(args);
    command.env("FG_TEST_DRAW_SAMPLES", project.git.join("draw"));
    let (report, ended) = document(&command.output().expect("the binary runs"));
    assert_eq!(ended, exit, "{report}");
    report
}

/// What the graph would have done, and why.
pub(super) fn compared(report: &Value) -> (String, String) {
    let graph = &target(report, "t")["cache"]["graph"];
    let text = |field: &str| graph[field].as_str().unwrap_or_default().to_owned();
    (text("result"), text("why"))
}

pub(super) fn home(project: &Project) -> PathBuf {
    project.sample.home.path().join("fastgate")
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
    assert_eq!(target(&report, "t")["status"], "failed", "{report}");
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
        assert!(target(&next, "t")["reused"].is_null(), "{what}: {next}");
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
    let config = home(&project).join("fastgate.toml");
    let before = fs::read_to_string(&config).expect("the config");
    fs::write(&config, format!("{before}\n[cache]\nrun-graph = 'off'\n")).expect("the config");
    red(&project);
    fs::write(&config, before).expect("the config");
    let next = run(&project, &[], 0);
    let same = match target(&next, "t")["reused"].is_null() {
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

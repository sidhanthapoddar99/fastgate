//! Runs on a machine whose config lets the run graph decide.

use super::compared::group_ran;
use super::created::{MAKES, creates};
use super::red_ends;
use super::rust::run_targets;
use super::shared_part;
use super::untold::home;
use super::whole::{COMMAND, Project};
use crate::common::{Sample, assert_reused, commit, target};
use std::fs;
use std::path::Path;

/// `project` on a machine where the graph decides.
fn decided(project: Project) -> Project {
    project.sample.lets_the_graph_decide();
    project
}

/// Deletes every pass below `folder`, and says how many there were.
fn delete_passes(folder: &Path) -> usize {
    let entries = fs::read_dir(folder).expect("a folder").flatten();
    let deleted = entries.map(|entry| match entry.path() {
        path if path.is_dir() => delete_passes(&path),
        path if entry.file_name().to_string_lossy().starts_with("pass-") => {
            fs::remove_file(path).expect("deleted");
            1
        }
        _ => 0,
    });
    deleted.sum()
}

/// No pass is left that could answer, and an edit still starts the test.
#[test]
fn the_graph_answers_by_itself_until_a_file_changes() {
    let project = decided(Project::command(COMMAND));
    project.fresh("the first run");
    for text in ["two", "three"] {
        let deleted = delete_passes(&home(&project).join("cache"));
        assert!(deleted > 0, "the passes are kept beside the graph");
        project.reused("the graph holds the green");
        project.write("data/input.txt", text);
        project.fresh_once("an edit");
    }
}

/// A red ends the greens of the graph and of the passes, whichever of them decides, so a machine can
/// change over at any time.
#[test]
fn a_red_under_one_rule_ends_the_green_under_every_other() {
    let project = red_ends::project(COMMAND);
    for (before, after) in [
        ("decide", "beside"),
        ("beside", "decide"),
        ("decide", "off"),
        ("off", "decide"),
    ] {
        project.sample.run_graph(before);
        project.write("data/input.txt", &format!("{before}, then {after}"));
        project.fresh_once(before);
        red_ends::run(&project, &["--no-cache", "t"], &["fail"], 1);
        project.sample.run_graph(after);
        project.fresh_once(&format!("red under {before}, then {after}"));
    }
}

/// The rule is no part of a key, so a red that a run saw under another one still counts when the
/// machine comes back to the first. The project has a service, whose keys take the machine's file
/// apart.
#[test]
fn a_red_under_another_rule_still_counts_on_the_way_back() {
    let project = red_ends::project(COMMAND);
    project.write(
        ".fastgate/resources/mail.yaml",
        "inputs: []\nstart: [{run: [mail, serve]}]\nstop: []\n",
    );
    commit(project.root(), "a service");
    let machine = home(&project).join("fastgate.toml");
    let before = fs::read_to_string(&machine).expect("the config");
    let limit = format!("{before}\n[resources]\ncontainer-memory = '64MiB'\n");
    fs::write(&machine, limit).expect("the config");
    for between in ["off", "beside"] {
        project.sample.run_graph("decide");
        project.write("data/input.txt", &format!("red under {between}"));
        project.fresh_once("decide");
        project.sample.run_graph(between);
        red_ends::run(&project, &["--no-cache", "t"], &["fail"], 1);
        project.sample.run_graph("decide");
        project.fresh_once(&format!("red under {between}, then decide"));
    }
}

/// What the machine says about itself is no part of what a test proved, so an edit of it starts
/// nothing. A setting that projects take from there is.
#[test]
fn an_edit_of_the_machine_s_file_starts_only_what_takes_a_setting_from_it() {
    let project = Project::command(COMMAND);
    let machine = home(&project).join("fastgate.toml");
    let before = fs::read_to_string(&machine).expect("the config");
    let set = |text: &str| fs::write(&machine, format!("{before}\n{text}")).expect("the config");
    project.fresh_once("the first run");
    for own in [
        "# a word\n",
        "[general]\ncheck-updates = false\n",
        "[retention]\nhistory-days = 9\n",
        "[cache]\nrun-graph = 'off'\n",
        "[cache]\nrun-graph = 'decide'\n",
    ] {
        set(own);
        project.reused(own);
    }
    set("[cache]\npass-env = ['OTHER']\n");
    project.fresh_once("a setting that every project takes");
}

/// One target of two was red over the same files in the same run, so the green of the other one is
/// no answer either. On one thread it starts after the red one ended.
#[test]
fn a_green_after_a_red_of_the_same_run_answers_nothing() {
    let red = "if mkdir 'GIT/first' 2> /dev/null; then exit 1; fi\n";
    let project = decided(shared_part::project("[machine]\ncpu = '1'\n", "", ""));
    shared_part::red_once(&project, red, false);
}

/// The next run finds a file that was not there when this one looked.
#[test]
fn a_declared_file_that_the_run_creates_is_part_of_the_work_that_it_proved() {
    let project = decided(creates(MAKES, "rewrites = ['gen/made.txt']\n"));
    project.fresh("the first run");
    project.reused("the run after the one that created the file");
    project.write("gen/made.txt", "edited");
    project.fresh_once("an edit to the created file");
    fs::remove_file(project.root().join("gen/made.txt")).expect("removed");
    project.fresh_once("the created file deleted");
}

/// The build folder says whether `alpha` alone takes its group's build again. Without that build its
/// test fails, so the green of the group is no answer any more.
#[test]
fn a_green_of_the_group_answers_one_target_while_the_folder_holds_its_build() {
    let project = Sample::new();
    project.lets_the_graph_decide();
    group_ran(&project, "auto");
    let alone = || run_targets(&project, &[], &["alpha"], &[]);
    let (exit, held) = alone();
    assert_eq!(exit, 0, "{held}");
    assert_reused(&held, &["alpha"]);
    fs::remove_dir_all(project.dir.path().join("target")).expect("the build's products");
    let (exit, fresh) = alone();
    assert_eq!(exit, 1, "{fresh}");
    assert_eq!(target(&fresh, "alpha")["rust_build"], "alone", "{fresh}");
}

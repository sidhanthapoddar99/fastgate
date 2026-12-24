//! `--changed` and the files a pass counts that the rules do not lead to. Git never lists an ignored
//! file, so an edit to one names no path; and a listed file behind a link, or anywhere in the reach
//! of a pass that counts all of it, may lie where no rule selects the target. Either way, a target
//! whose pass counts the file is looked up all the same.

mod compiled;
mod ctest;
mod exceptions;
mod other_units;
mod parts;
mod records;
mod spelled;

use super::whole::Project;
use crate::common::{commit, document};
use serde_json::Value;
use std::fs;
use std::path::Path;

/// A lane whose boundary names `data/dist/named.json`, whose target reads `data/fixture.log`, and
/// whose test also opens `data/dist/fixture.json`, which nothing names. Git ignores all three.
const LANE: &str = "[boundary.fixture]\npaths = ['note', 'data/**']\ninclude = ['data/dist/named.json']\n\
                    [target.t]\nboundary = 'fixture'\nrunner = 'command'\ncommand = ['sh', 'note']\n\
                    reads = ['data/fixture.log']\n";

fn lane() -> Project {
    let project = Project::command(LANE);
    project.write(".gitignore", "/target\n/data/dist/\n/data/fixture.log\n");
    for path in [
        "data/dist/named.json",
        "data/dist/fixture.json",
        "data/fixture.log",
    ] {
        project.write(path, "A");
    }
    project.write(
        "note",
        "echo run >> 'GIT/ran'\ncat data/dist/named.json data/fixture.log data/dist/fixture.json\n",
    );
    commit(project.root(), "a lane with ignored files");
    project
}

/// One `run --changed HEAD`, its report and its exit.
fn changed(project: &Project) -> (Value, i32) {
    let out = project
        .sample
        .kept_command()
        .args(["run", "--json", "--changed", "HEAD"])
        .output();
    document(&out.expect("the binary runs"))
}

/// Every note the runs kept in the home, by name, as a prune of the notes removes them.
fn forget_notes(folder: &Path) {
    for entry in fs::read_dir(folder).expect("a folder").flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            forget_notes(&path);
        } else if name.starts_with("stat-") && name.ends_with(".json") {
            fs::remove_file(&path).expect("removed");
        }
    }
}

#[test]
fn an_edit_to_an_ignored_file_the_pass_counts_selects_the_target() {
    let project = lane();
    project.fresh_once("the first run");
    let (report, exit) = changed(&project);
    assert_eq!(exit, 3, "nothing changed: {report}");
    for (path, text) in [
        ("data/dist/named.json", "B"),
        ("data/fixture.log", "B"),
        ("data/dist/fixture.json", "B"),
    ] {
        project.write(path, text);
        let before = project.ran();
        let (report, exit) = changed(&project);
        assert_eq!(exit, 0, "{path}: {report}");
        assert_eq!(project.ran(), before + 1, "{path}: {report}");
        let (report, exit) = changed(&project);
        assert_eq!(exit, 3, "{path} is as the new pass counts it: {report}");
    }
}

/// What a pass counts is no note, so it outlives the notes beside it.
#[test]
fn lost_notes_leave_no_edit_unseen() {
    // With no declared read or include, only the record of the pass names the file.
    let lane = LANE.replace("reads = ['data/fixture.log']", "");
    let project = Project::command(&lane.replace("include = ['data/dist/named.json']\n", ""));
    project.write(".gitignore", "/data/dist/\n");
    project.write("data/dist/fixture.json", "A");
    project.write(
        "note",
        "cat data/dist/fixture.json\necho run >> 'GIT/ran'\n",
    );
    commit(project.root(), "only the observed file");
    project.fresh_once("the first run");
    forget_notes(project.sample.home.path());
    project.write("data/dist/fixture.json", "B");
    let before = project.ran();
    let (report, exit) = changed(&project);
    assert_eq!((exit, project.ran()), (0, before + 1), "{report}");
}

/// A target whose config names ignored files is looked up though nothing that Git lists changed,
/// because a new file there may count.
#[test]
fn a_target_that_names_ignored_files_is_looked_up_on_every_change_set() {
    let project = lane();
    project.write(".fastignore", "!/data/dist/**\n");
    commit(project.root(), "count ignored inputs");
    let (plan, exit) = planned(&project);
    assert_eq!(exit, 0, "{plan}");
    assert_eq!(kinds(&plan), ["ignored-declared"], "{plan}");
}

/// One `plan --changed HEAD`, its document and its exit.
fn planned(project: &Project) -> (Value, i32) {
    let out = project
        .sample
        .kept_command()
        .args(["plan", "--json", "--changed", "HEAD"])
        .output();
    document(&out.expect("the binary runs"))
}

/// The kinds of the reasons the plan gives to run `t`, none when it does not run it.
fn kinds(plan: &Value) -> Vec<String> {
    let targets = plan["targets"].as_array().into_iter().flatten();
    let t = targets.filter(|target| target["name"] == "t");
    let reasons = t.flat_map(|target| target["reasons"].as_array().into_iter().flatten());
    let kinds = reasons.filter_map(|reason| reason["kind"].as_str());
    kinds.map(str::to_owned).collect()
}

/// After an edit Git shows, the plan of only what changed gives `t` the reasons `expected`, and a
/// run of only what changed starts its test once for each.
#[track_caller]
fn selects(project: &Project, edit: impl FnOnce(&Project), expected: &[&str]) {
    edit(project);
    let (plan, _) = planned(project);
    assert_eq!(kinds(&plan), expected, "{plan}");
    let before = project.ran();
    let (report, exit) = changed(project);
    let starts = usize::from(!expected.is_empty());
    assert_eq!(project.ran(), before + starts, "{report}");
    assert!(starts == 0 || exit == 0, "{report}");
}

/// Docs no target owns, and a lane whose test reads `lane/docs/guide.md`, which a link Git lists
/// makes the doc `docs/guide.md` when `linked`.
fn behind_a_link(linked: bool) -> Project {
    let project = Project::command(
        "[boundary.lane]\npaths = ['note', 'lane/**']\n[[rule]]\npaths = ['docs/**']\nignore = true\n\
         [target.t]\nboundary = 'lane'\nrunner = 'command'\ncommand = ['sh', 'note']\n",
    );
    project.write("docs/guide.md", "one\n");
    project.write("lane/own.txt", "one\n");
    let read = "cat lane/docs/guide.md 2>/dev/null || true\n";
    project.write("note", &format!("{}{read}", super::whole::NOTE));
    if linked {
        std::os::unix::fs::symlink("../docs", project.root().join("lane/docs")).expect("a link");
    }
    commit(project.root(), "a doc behind a link");
    project.fresh_once("the first run");
    project
}

#[test]
fn an_edit_behind_a_link_the_pass_counts_selects_the_target() {
    let project = behind_a_link(true);
    let (plan, _) = planned(&project);
    assert!(kinds(&plan).is_empty(), "nothing changed: {plan}");
    let edit = |p: &Project| p.write("docs/guide.md", "two\n");
    selects(&project, edit, &["ignored-linked"]);
    let gone = |p: &Project| fs::remove_file(p.root().join("docs/guide.md")).expect("removed");
    selects(&project, gone, &["ignored-linked"]);
}

/// A new link that the config says is no change still leads the pass to files that can change.
#[test]
fn an_edit_behind_an_untracked_link_that_is_no_change_selects_the_target() {
    let project = Project::command(
        "[selection]\nignore-untracked = ['lane/new/**']\n\
         [boundary.lane]\npaths = ['note', 'lane/**']\n\
         [target.t]\nboundary = 'lane'\nrunner = 'command'\ncommand = ['sh', 'note']\n",
    );
    project.write("away/data.txt", "one\n");
    project.write("lane/own.txt", "one\n");
    commit(project.root(), "a file outside the lane");
    fs::create_dir(project.root().join("lane/new")).expect("a folder");
    let link = project.root().join("lane/new/data.txt");
    std::os::unix::fs::symlink("../../away/data.txt", link).expect("a link");
    project.fresh_once("the first run");
    let (plan, _) = planned(&project);
    assert!(kinds(&plan).is_empty(), "nothing changed: {plan}");
    let edit = |p: &Project| p.write("away/data.txt", "two\n");
    selects(&project, edit, &["ignored-linked"]);
}

#[test]
fn a_target_with_no_link_and_no_whole_reach_is_not_looked_up() {
    let project = behind_a_link(false);
    let edit = |p: &Project| p.write("docs/guide.md", "two\n");
    selects(&project, edit, &[]);
}

/// A Rust lane whose doctest reads a file through a renamed file macro, which no scan can name, so
/// its pass counts every file Git lists in its lane, docs too.
const WHOLE_REACH: &str = "/// ```\n/// use std::include_str as fixture;\n/// assert_eq!(fixture!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/docs/example.txt\")).trim(), \"ok\");\n/// ```\npub fn shared() {}\n\
    #[test]\nfn counted() {\n    use std::io::Write;\n    let log = std::fs::OpenOptions::new().create(true).append(true).open(\"GIT/ran\");\n    \
    log.unwrap().write_all(b\"run\\n\").unwrap();\n}\n";

#[test]
fn an_edit_in_the_reach_of_a_pass_that_counts_all_of_it_selects_the_target() {
    let project = Project::rust(
        "[boundary.lane]\npaths = ['Cargo.toml', 'Cargo.lock', 'src/**', 'docs/**']\n\
         [[rule]]\npaths = ['**/*.md']\nignore = true\n\
         [target.t]\nboundary = 'lane'\nrunner = 'rust'\nbudget = '60s'\n",
    );
    project.write("src/lib.rs", WHOLE_REACH);
    project.write("docs/example.txt", "ok\n");
    project.write("docs/notes.md", "one\n");
    project.write("away/notes.md", "one\n");
    project.write("away/linked.txt", "one\n");
    let link = project.root().join("docs/linked.md");
    std::os::unix::fs::symlink("../away/linked.txt", link).expect("a link");
    commit(project.root(), "a doctest whose file no scan can name");
    project.fresh_once("the first run");
    selects(&project, |p| p.write("away/notes.md", "two\n"), &[]);
    let edit = |p: &Project| p.write("docs/notes.md", "two\n");
    selects(&project, edit, &["ignored-reach"]);
    // The boundary leaves the link out, and the pass counts it and what it leads to.
    let edit = |p: &Project| p.write("away/linked.txt", "two\n");
    selects(&project, edit, &["ignored-linked"]);
}

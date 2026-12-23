//! What a checkout keeps of the ignored files that its passes count. Git names no such file, so a
//! record that is lost must have its target looked up, and never leave it out.

use super::super::whole::Project;
use super::{changed, planned};
use crate::common::{commit, document};
use crate::execution::run::after_a_wait;
use std::fs;
use std::path::{Path, PathBuf};

/// The ignored file that the test opens and that nothing in the config names.
const OPENED: &str = "data/dist/fixture.json";

const LANE: &str = "[boundary.lane]\npaths = ['note', 'data/**']\n\
                    [target.t]\nboundary = 'lane'\nrunner = 'command'\ncommand = ['sh', 'note']\n";

/// A lane whose test opens [`OPENED`].
fn lane() -> Project {
    let project = Project::command(LANE);
    project.write(".gitignore", "/data/dist/\n");
    project.write(OPENED, "A");
    project.write("note", &format!("echo run >> 'GIT/ran'\ncat {OPENED}\n"));
    commit(project.root(), "a lane whose test opens an ignored file");
    project
}

/// Every file in the project's store, but no pass, that names `path`.
fn records_of(project: &Project, path: &str) -> Vec<PathBuf> {
    fn walk(folder: &Path, found: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(folder).expect("a folder").flatten() {
            match entry.path() {
                path if path.is_dir() => walk(&path, found),
                path => found.push(path),
            }
        }
    }
    let mut all = Vec::new();
    walk(&project.sample.home.path().join("fastgate/cache"), &mut all);
    all.retain(|file| {
        let name = file.file_name().expect("a name").to_string_lossy();
        let text = fs::read(file).unwrap_or_default();
        !name.starts_with("pass-") && String::from_utf8_lossy(&text).contains(path)
    });
    all
}

/// An edit to [`OPENED`] that `run --changed` finds, whatever became of the record.
#[track_caller]
fn finds_the_edit(project: &Project, text: &str) {
    project.write(OPENED, text);
    let before = project.ran();
    let (report, exit) = changed(project);
    assert_eq!((exit, project.ran()), (0, before + 1), "{report}");
}

#[test]
fn a_damaged_record_selects_its_target() {
    for damage in [&b""[..], b"torn"] {
        let project = lane();
        project.fresh_once("the first run");
        let records = records_of(&project, OPENED);
        assert!(!records.is_empty(), "the pass left a record");
        for record in &records {
            fs::write(record, damage).expect("damaged");
        }
        finds_the_edit(&project, "B");
        let (report, exit) = changed(&project);
        assert_eq!(exit, 3, "the new record is whole: {report}");
    }
}

/// The key counts each ignored file in the folders of the target, whether or not the config or the
/// test names it.
#[test]
fn an_edit_to_an_ignored_file_that_only_a_wildcard_reaches_selects_the_target() {
    let project = Project::command(
        "[boundary.lane]\npaths = ['note', 'notes/**']\n\
         [target.t]\nboundary = 'lane'\nrunner = 'command'\ncommand = ['sh', 'note']\n",
    );
    project.write(".gitignore", "/notes/made/\n");
    project.write("notes/made/a.txt", "A");
    project.write("note", "echo run >> 'GIT/ran'\n");
    commit(project.root(), "a lane with an ignored file");
    project.fresh_once("the first run");
    let (report, exit) = changed(&project);
    assert_eq!(exit, 3, "nothing changed: {report}");
    project.write("notes/made/a.txt", "A");
    let (report, exit) = changed(&project);
    assert_eq!(exit, 3, "the same content: {report}");
    project.write("notes/made/a.txt", "B");
    let before = project.ran();
    let (report, exit) = changed(&project);
    assert_eq!((exit, project.ran()), (0, before + 1), "{report}");
}

/// The key counts an install by what the installer wrote down, so an install that changed nothing
/// selects nothing, and one that changed something selects who can load it.
#[test]
fn an_install_selects_its_targets_only_when_it_changed_something() {
    let mark = "node_modules/.package-lock.json";
    let project = lane();
    project.write(".gitignore", "/data/dist/\n/node_modules/\n");
    commit(project.root(), "ignore the packages");
    project.write(mark, "one");
    project.fresh_once("the first run");
    project.write(mark, "one");
    let (report, exit) = changed(&project);
    assert_eq!(exit, 3, "the same packages: {report}");
    project.write(mark, "two");
    let before = project.ran();
    let (report, exit) = changed(&project);
    assert_eq!((exit, project.ran()), (0, before + 1), "{report}");
}

/// `cache prune` may drop what a checkout noted, but not silently what its passes count.
#[cfg(target_os = "linux")]
#[test]
fn a_prune_leaves_no_edit_unseen() {
    let project = lane();
    project.fresh_once("the first run");
    let home = project.sample.home.path().join("fastgate");
    fs::create_dir_all(&home).expect("the home");
    let limits = "[retention]\nmax-trace-bytes = 0\n";
    fs::write(home.join("fastgate.toml"), limits).expect("the machine's limits");
    let (report, output) = project.sample.json(&["cache", "prune", "--apply"]);
    assert!(output.status.success(), "{report}");
    finds_the_edit(&project, "B");
}

/// A build reads an ignored file, such as a generated source. Git names no edit to it, and the
/// list of what builds read is only compared with what Git names.
#[test]
fn an_edit_to_an_ignored_file_the_build_compiled_in_selects_the_target() {
    let project = Project::rust(
        "[boundary.lane]\npaths = ['Cargo.toml', 'Cargo.lock', 'src/**']\n\
         [target.t]\nboundary = 'lane'\nrunner = 'rust'\nlib = true\nbudget = '60s'\n",
    );
    project.write(".gitignore", "/target\n/made/\n");
    project.write("made/data.txt", "one\n");
    project.write(
        "src/lib.rs",
        "#[test]\nfn counted() {\n    use std::io::Write;\n    let log = \
         std::fs::OpenOptions::new().create(true).append(true).open(\"GIT/ran\");\n    \
         log.unwrap().write_all(b\"run\\n\").unwrap();\n    \
         assert!(!include_str!(\"../made/data.txt\").is_empty());\n}\n",
    );
    commit(project.root(), "a crate that compiles in an ignored file");
    project.fresh_once("the first run");
    let (plan, _) = planned(&project);
    assert!(super::kinds(&plan).is_empty(), "nothing changed: {plan}");
    project.write("made/data.txt", "two\n");
    let before = project.ran();
    let (report, _) = changed(&project);
    assert_eq!(project.ran(), before + 1, "{report}");
}

/// The settings of a project with one thread, where each target starts after the one before it
/// passed.
const IN_TURN: &str = "[share]\ncpu = '1'\n";

/// Three lanes whose tests open one ignored file that no config names. All passed once.
fn sharing(settings: &str) -> Project {
    let lane = |name: &str| {
        format!(
            "[boundary.lane-{name}]\npaths = ['{name}.sh', 'data/**']\n[target.{name}]\n\
             boundary = 'lane-{name}'\nrunner = 'command'\ncommand = ['sh', '{name}.sh']\n"
        )
    };
    let lanes = ["a", "b", "c"].map(lane).concat();
    let project = Project::command(&format!("{settings}{lanes}"));
    project.write(".gitignore", "/data/dist/\n");
    project.write(OPENED, "A");
    for name in ["a", "b", "c"] {
        let test = format!("echo {name} >> 'GIT/ran'\ncat {OPENED}\n");
        project.write(&format!("{name}.sh"), &test);
    }
    commit(project.root(), "three lanes that open one ignored file");
    let all = project
        .sample
        .kept_command()
        .args(["run", "--json"])
        .output();
    let (report, exit) = document(&all.expect("the binary runs"));
    assert_eq!((exit, project.ran()), (0, 3), "{report}");
    project
}

/// A pass renews the record of its target, which then shows no change. The targets that start
/// later belong to the same run all the same.
#[test]
fn a_run_keeps_its_selection_while_its_targets_pass() {
    let project = sharing(IN_TURN);
    project.write(OPENED, "B");
    let before = project.ran();
    let (report, exit) = changed(&project);
    assert_eq!((exit, project.ran()), (0, before + 3), "{report}");
    let (report, exit) = changed(&project);
    assert_eq!(exit, 3, "every record is of the new pass: {report}");
}

/// An edit that lands while the run waits for the machine changes what the run was asked to check.
#[test]
fn an_edit_to_an_ignored_file_while_the_run_waits_ends_it() {
    for (edits, exit) in [(false, 0), (true, 3)] {
        let project = sharing("");
        let edited = format!("echo b >> 'GIT/ran'\ntrue\ncat {OPENED}\n");
        project.write("b.sh", &edited);
        let mut command = project.sample.kept_command();
        let command = command.args(["run", "--json", "--changed", "HEAD"]);
        let out = after_a_wait(&project.sample, command, || {
            if edits {
                project.write(OPENED, "B");
            }
        });
        let (report, ended) = document(&out);
        let ran = usize::from(!edits);
        assert_eq!((ended, project.ran()), (exit, 3 + ran), "{report}");
        let said = report.to_string();
        let changed = said.contains("selected targets changed while the run waited");
        assert_eq!(changed, edits, "{report}");
    }
}

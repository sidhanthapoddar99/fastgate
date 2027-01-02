//! What a checkout keeps of the ignored files that its passes count. Git names no such file, so a
//! record that is lost must have its target looked up, and never leave it out.

use super::super::whole::{CHECK, Project};
use super::{changed, command_of, library_of, planned};
use crate::common::{commit, document, git, target};
use crate::execution::run::after_a_wait;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

/// The ignored file that the test opens and that nothing in the config names.
const OPENED: &str = "data/dist/fixture.json";

/// A lane whose test opens [`OPENED`].
fn lane() -> Project {
    let project = Project::custom(&command_of("note, data/**"));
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

/// The look that a damaged record costs finds the pass, and leaves a whole record.
#[test]
fn a_damaged_record_costs_one_look_and_no_run() {
    let project = lane();
    project.fresh_once("the first run");
    for record in records_of(&project, OPENED) {
        fs::write(record, b"").expect("damaged");
    }
    let before = project.ran();
    let (report, exit) = changed(&project);
    assert_eq!((exit, project.ran()), (0, before), "{report}");
    assert!(!target(&report, CHECK)["reused"].is_null(), "{report}");
    let (report, exit) = changed(&project);
    assert_eq!(exit, 3, "the look left a whole record: {report}");
    finds_the_edit(&project, "B");
}

/// fastgate 0.6 keeps its own file and no record. Its pass answers one look, which leaves a record.
#[test]
fn a_pass_with_no_record_is_looked_up_once() {
    let project = lane();
    project.fresh_once("the first run");
    let older = || {
        let records = records_of(&project, "\"pass\"");
        assert!(!records.is_empty(), "the pass left a record");
        records
            .iter()
            .for_each(|record| fs::remove_file(record).expect("removed"));
    };
    older();
    let before = project.ran();
    let (report, exit) = changed(&project);
    assert_eq!((exit, project.ran()), (0, before), "{report}");
    assert!(!target(&report, CHECK)["reused"].is_null(), "{report}");
    let (report, exit) = changed(&project);
    assert_eq!(exit, 3, "the look left a record: {report}");
    older();
    finds_the_edit(&project, "B");
}

/// fastgate 0.6 beside this version stores its pass and leaves the record of the pass before it. A
/// file that is as that record has it is then not as the last pass counted it.
#[test]
fn a_record_beside_a_later_pass_of_an_older_version_hides_no_edit() {
    let project = lane();
    project.fresh_once("the first run");
    let read = |path: PathBuf| (fs::read(&path).expect("a record"), path);
    let records = records_of(&project, "\"pass\"").into_iter().map(read);
    let records: Vec<_> = records.collect();
    assert!(!records.is_empty(), "the pass left a record");
    finds_the_edit(&project, "B");
    for (text, record) in &records {
        fs::write(record, text).expect("the record of before");
    }
    // The stale record matches "A", but `--changed` must still select the target instead of
    // exiting 3; in decide mode the graph still holds Run 1's valid green for "A", whereas an
    // untested edit ("C") runs fresh in both modes.
    project.write(OPENED, "A");
    let (report, exit) = changed(&project);
    assert_eq!(
        exit, 0,
        "the stale record must not skip the target: {report}"
    );
    let (report, exit) = changed(&project);
    assert_eq!(exit, 3, "the new record is whole: {report}");
    finds_the_edit(&project, "C");
}

/// A second worktree of the project, at its commit, with the ignored `files`.
fn worktree(project: &Project, files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let beside = tempfile::tempdir().expect("a folder");
    let tree = beside.path().join("tree");
    let path = tree.to_str().expect("a UTF-8 path");
    git(project.root(), &["worktree", "add", "-q", "--detach", path]);
    fs::create_dir_all(tree.join("data/dist")).expect("a folder");
    for (file, text) in files {
        fs::write(tree.join(file), text).expect("an ignored file");
    }
    (beside, tree)
}

fn changed_in(project: &Project, tree: &Path) -> (Value, i32) {
    let mut command = project.sample.kept_command();
    let command = command.current_dir(tree);
    let out = command
        .args(["run", "--only", "tests", "--json", "--changed", "HEAD"])
        .output();
    document(&out.expect("the binary runs"))
}

/// An edit to [`OPENED`] in `tree` that `run --changed` finds there.
#[track_caller]
fn finds_the_edit_in(project: &Project, tree: &Path) {
    let run = || changed_in(project, tree);
    let before = project.ran();
    let (report, exit) = run();
    assert_eq!(
        (exit, project.ran()),
        (3, before),
        "nothing changed: {report}"
    );
    fs::write(tree.join(OPENED), "B").expect("the edit");
    let (report, _) = run();
    assert_eq!(project.ran(), before + 1, "{report}");
}

/// A pass that another checkout made answers here too, and counts this checkout's ignored file.
#[test]
fn a_reused_pass_leaves_a_record_in_the_checkout_that_reuses_it() {
    let project = lane();
    project.fresh_once("the first run");
    let (_beside, tree) = worktree(&project, &[(OPENED, "A")]);
    let (report, exit) = changed_in(&project, &tree);
    assert_eq!(
        exit, 3,
        "nothing passed here yet, and nothing changed: {report}"
    );
    let before = project.ran();
    let report = project.run_in(&tree);
    assert_eq!(project.ran(), before, "the pass answers here: {report}");
    finds_the_edit_in(&project, &tree);
}

/// The last pass that a checkout made can count other files than the one it reuses next.
#[test]
fn a_reused_pass_replaces_the_record_of_another_pass() {
    let project = lane();
    project.fresh_once("the pass that opens the file");
    let other = "data/dist/other.json";
    let (_beside, tree) = worktree(&project, &[(OPENED, "A"), (other, "A")]);
    let note = fs::read_to_string(tree.join("note")).expect("the note");
    fs::write(tree.join("note"), note.replace(OPENED, other)).expect("the edit");
    let before = project.ran();
    project.run_in(&tree);
    assert_eq!(project.ran(), before + 1, "a pass that opens another file");
    fs::write(tree.join("note"), note).expect("the edit undone");
    project.run_in(&tree);
    assert_eq!(project.ran(), before + 1, "the pass of the other checkout");
    finds_the_edit_in(&project, &tree);
}

/// The key counts each ignored file in the folders of the target, whether or not the config or the
/// test names it.
#[test]
fn an_edit_to_an_ignored_file_that_only_a_wildcard_reaches_selects_the_target() {
    let project = Project::custom(&command_of("note, notes/**"));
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

/// uv, pip and Bun leave no one file that speaks for all their packages. A package that is new,
/// gone or updated selects who can load it. One that was installed again as it was costs one look,
/// and no run.
#[test]
fn a_package_that_is_new_gone_or_updated_selects_its_targets() {
    let python = |name: &str, version: &str| {
        let site = ".venv/lib/python3.13/site-packages";
        let list = format!("{site}/{name}-{version}.dist-info/RECORD");
        (list, format!("{name}/__init__.py,,\n"))
    };
    let bun = |name: &str, version: &str| {
        let own = format!("node_modules/{name}/package.json");
        (own, format!(r#"{{"version":"{version}"}}"#))
    };
    type Package = fn(&str, &str) -> (String, String);
    let installers: [(&str, Package); 2] = [(".venv", python), ("node_modules", bun)];
    for (home, package) in installers {
        let project = lane();
        project.write(".gitignore", "/data/dist/\n/.venv/\n/node_modules/\n");
        commit(project.root(), "ignore the packages");
        project.write(".venv/pyvenv.cfg", "home = /usr/bin\n");
        let install = |name, version| {
            let (path, text) = package(name, version);
            project.write(&path, &text);
        };
        let remove = |name, version| {
            let path = project.root().join(package(name, version).0);
            fs::remove_dir_all(path.parent().expect("a folder")).expect("removed");
        };
        let finds = |what: &str| {
            let before = project.ran();
            let (report, exit) = changed(&project);
            assert_eq!(
                (exit, project.ran()),
                (0, before + 1),
                "{home}: {what}: {report}"
            );
        };
        install("one", "1.0");
        project.fresh_once("the first run");
        install("one", "1.0");
        // From then on the revisions of the files say that they are the same.
        std::thread::sleep(fastgate_base::fs::file::QUIET * 11 / 10);
        let before = project.ran();
        let (report, _) = changed(&project);
        assert_eq!(project.ran(), before, "{home}: installed again: {report}");
        let (report, exit) = changed(&project);
        assert_eq!(exit, 3, "{home}: once more: {report}");
        install("two", "1.0");
        finds("a new package");
        remove("one", "1.0");
        install("one", "2.0");
        finds("an updated one");
        remove("two", "1.0");
        finds("one is gone");
    }
}

/// A package that is used where it lies is an input of each target whose manifest names it, with
/// those that it names itself. Another one in the same environment is not.
#[test]
fn a_package_used_where_it_lies_counts_for_who_names_it() {
    follows_package(
        "api/pyproject.toml",
        "[project]\nname = 'api'\ndependencies = ['My_Shared>=1']\n",
    );
}

#[test]
fn a_requirements_file_names_an_editable_dependency() {
    follows_package("api/requirements.txt", "-e ../libs/my_shared\n");
}

#[test]
fn a_setup_script_names_an_editable_dependency() {
    follows_package(
        "api/setup.py",
        "setup(name='api', install_requires=['My_Shared>=1'])\n",
    );
}

fn follows_package(path: &str, requires: &str) {
    let project = Project::custom(&command_of("note, data/**, api/**"));
    project.write(".gitignore", "/.venv/\n");
    project.write("note", "echo run >> 'GIT/ran'\n");
    project.write(".venv/pyvenv.cfg", "home = /usr/bin\n");
    let manifest = |name: &str, needs: &str| {
        format!("[project]\nname = \"{name}\"\ndependencies = [{needs}]\n")
    };
    project.write(path, requires);
    let root = project.root().canonicalize().expect("a folder");
    for (name, needs) in [
        ("my_shared", "\"core\""),
        ("core", ""),
        ("other", "\"core\""),
    ] {
        let folder = format!("libs/{name}");
        project.write(&format!("{folder}/pyproject.toml"), &manifest(name, needs));
        project.write(&format!("{folder}/src/{name}.py"), "ONE = 1\n");
        let site = ".venv/lib/python3.13/site-packages";
        let at = root.join(&folder).display().to_string();
        let url = format!(r#"{{"url":"file://{at}","dir_info":{{"editable":true}}}}"#);
        let info = format!("{site}/{name}-1.0.dist-info");
        project.write(&format!("{info}/direct_url.json"), &url);
        project.write(&format!("{info}/RECORD"), &format!("_{name}.pth,,\n"));
        project.write(&format!("{site}/_{name}.pth"), &format!("{at}/src\n"));
    }
    commit(project.root(), "a workspace");
    project.fresh_once("the first run");
    project.write("libs/my_shared/src/my_shared.py", "ONE = 2\n");
    project.fresh_once("a plain run sees the package that the manifest names");
    for (path, runs) in [
        ("libs/my_shared/src/my_shared.py", 1),
        ("libs/core/src/new.py", 1),
        ("libs/other/src/other.py", 0),
        ("libs/core/README.md", 0),
    ] {
        project.write(path, "ONE = 3\n");
        let before = project.ran();
        let (report, exit) = changed(&project);
        assert_eq!(
            (exit, project.ran()),
            (0, before + runs),
            "{path}: {report}"
        );
    }
}

/// `cache prune` may drop what a checkout noted, but not silently what its passes count.
#[cfg(target_os = "linux")]
#[test]
fn a_prune_leaves_no_edit_unseen() {
    let project = lane();
    project.fresh_once("the first run");
    let home = project.sample.home.path().join("fastgate");
    fs::create_dir_all(&home).expect("the home");
    let limits = "retention: { max-trace-bytes: 0 }\n";
    fs::write(home.join("fastgate.yaml"), limits).expect("the machine's limits");
    let (report, output) = project.sample.json(&["cache", "prune", "--apply"]);
    assert!(output.status.success(), "{report}");
    finds_the_edit(&project, "B");
}

/// A build reads an ignored file, such as a generated source. Git names no edit to it, and the
/// list of what builds read is only compared with what Git names.
#[test]
fn an_edit_to_an_ignored_file_the_build_compiled_in_selects_the_target() {
    let lane = library_of("Cargo.toml, Cargo.lock, src/**") + "    case-limit: 60s\n";
    let project = Project::cargo(&lane);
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

/// A machine with one thread, where each check starts after the one before it passed.
const ONE_THREAD: &str = "cpu=1 memory=16GiB";

/// Three lanes whose tests open one ignored file that no config names. All passed once on
/// `machine`, or on this computer.
fn sharing(settings: &str, machine: Option<&str>) -> Project {
    let lane = |name: &str| {
        let own = command_of(&format!("{name}.sh, data/**"));
        own.replace("[sh, note]", &format!("[sh, {name}.sh]"))
    };
    let [a, b, c] = ["a", "b", "c"].map(lane);
    let project = Project::custom_with(&[
        ("fastgate.yaml", settings),
        ("boundaries/a.yaml", &a),
        ("boundaries/b.yaml", &b),
        ("boundaries/c.yaml", &c),
    ]);
    if let Some(machine) = machine {
        project.sample.machine(machine);
    }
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
        .args(["run", "--only", "tests", "--json"])
        .output();
    let (report, exit) = document(&all.expect("the binary runs"));
    assert_eq!((exit, project.ran()), (0, 3), "{report}");
    project
}

/// A pass renews the record of its target, which then shows no change. The targets that start
/// later belong to the same run all the same.
#[test]
fn a_run_keeps_its_selection_while_its_targets_pass() {
    let project = sharing("", Some(ONE_THREAD));
    project.write(OPENED, "B");
    let before = project.ran();
    let (report, exit) = changed(&project);
    assert_eq!((exit, project.ran()), (0, before + 3), "{report}");
    let (report, exit) = changed(&project);
    assert_eq!(exit, 3, "every record is of the new pass: {report}");
}

/// The starter answers `a` from its pass and leaves a whole record, before a worker runs `b`.
#[test]
fn a_run_keeps_its_selection_when_a_look_repairs_a_record() {
    let project = sharing("", Some(ONE_THREAD));
    for record in records_of(&project, OPENED) {
        fs::write(record, b"").expect("damaged");
    }
    let edited = format!("echo b >> 'GIT/ran'\ntrue\ncat {OPENED}\n");
    project.write("b.sh", &edited);
    let before = project.ran();
    let (report, exit) = changed(&project);
    assert_eq!((exit, project.ran()), (0, before + 1), "{report}");
    assert!(!target(&report, "a.unit")["reused"].is_null(), "{report}");
}

/// The gate answers every target from its pass, which leaves whole records, and then selects again
/// to see that nothing moved during its look.
#[test]
fn a_gate_keeps_its_selection_when_its_look_repairs_a_record() {
    let project = sharing("gate: { without: [lint, typecheck] }\n", None);
    for record in records_of(&project, OPENED) {
        fs::write(record, b"").expect("damaged");
    }
    let gate = || {
        let out = project
            .sample
            .kept_command()
            .args(["run", "--delta", "HEAD", "--json"])
            .output();
        document(&out.expect("the binary runs"))
    };
    let before = project.ran();
    let (report, exit) = gate();
    assert_eq!((exit, project.ran()), (0, before), "{report}");
}

/// An edit that lands while the run waits for the machine changes what the run was asked to check.
#[test]
fn an_edit_to_an_ignored_file_while_the_run_waits_ends_it() {
    for (edits, exit) in [(false, 0), (true, 3)] {
        let project = sharing("", None);
        let edited = format!("echo b >> 'GIT/ran'\ntrue\ncat {OPENED}\n");
        project.write("b.sh", &edited);
        let mut command = project.sample.kept_command();
        let command = command.args(["run", "--only", "tests", "--json", "--changed", "HEAD"]);
        let out = after_a_wait(&project.sample, command, || {
            if edits {
                project.write(OPENED, "B");
            }
        });
        let (report, ended) = document(&out);
        let ran = usize::from(!edits);
        assert_eq!((ended, project.ran()), (exit, 3 + ran), "{report}");
        let said = report.to_string();
        let changed = said.contains("the selected checks changed while the run waited");
        assert_eq!(changed, edits, "{report}");
    }
}

/// Three ordered lanes `a -> b -> c` with fail-fast on, all passed once on one thread.
fn ordered_sharing(extra: &[(&str, &str)], a_body: &str, c_body: &str) -> Project {
    let lane = |name: &str, after: &str| {
        let mut own = command_of(&format!("{name}.sh, data/**"))
            .replace("[sh, note]", &format!("[sh, {name}.sh]"));
        if !after.is_empty() {
            own.push_str(&format!("    after: [{after}]\n"));
        }
        own
    };
    let [a, b, c] = [lane("a", ""), lane("b", "a.unit"), lane("c", "b.unit")];
    let mut files: Vec<(&str, &str)> = vec![
        ("fastgate.yaml", "checks: { fail-fast: true }\n"),
        ("boundaries/a.yaml", &a),
        ("boundaries/b.yaml", &b),
        ("boundaries/c.yaml", &c),
    ];
    files.extend_from_slice(extra);
    let project = Project::custom_with(&files);
    project.sample.machine(ONE_THREAD);
    project.write(".gitignore", "/data/dist/\n");
    project.write(OPENED, "A");
    project.write(
        "a.sh",
        &format!("echo a >> 'GIT/ran'\n{a_body}cat {OPENED}\n"),
    );
    project.write("b.sh", &format!("echo b >> 'GIT/ran'\ncat {OPENED}\n"));
    project.write(
        "c.sh",
        &format!("echo c >> 'GIT/ran'\n{c_body}cat {OPENED}\n"),
    );
    project
}

fn seed_all(project: &Project, expected: usize) {
    let all = project
        .sample
        .kept_command()
        .args(["run", "--only", "tests", "--json"])
        .output();
    let (report, exit) = document(&all.expect("the binary runs"));
    assert_eq!((exit, project.ran()), (0, expected), "{report}");
}

#[test]
fn an_edit_to_one_checks_settings_stops_only_that_check() {
    let edit = "if [ -f .git/arm ]; then printf '    case-limit: 12s\\n' >> .fastgate/boundaries/c.yaml; fi\n";
    let project = ordered_sharing(&[], edit, "");
    commit(project.root(), "ordered lanes");
    seed_all(&project, 3);
    fs::write(project.root().join(".git/arm"), "1").unwrap();
    project.write(OPENED, "B");
    let before = project.ran();
    let (report, exit) = changed(&project);
    assert_eq!(exit, 3, "{report:#}");
    assert_eq!(
        project.ran(),
        before + 2,
        "a and b ran, c did not: {report:#}"
    );
    assert_eq!(target(&report, "a.unit")["status"], "passed", "{report:#}");
    assert_eq!(target(&report, "b.unit")["status"], "passed", "{report:#}");
    assert_eq!(target(&report, "c.unit")["status"], "not_run", "{report:#}");
    let diags = report["diagnostics"].as_array().unwrap();
    assert!(
        diags
            .iter()
            .any(|d| d["code"] == "FG9013" && d["cause"].as_str().unwrap_or("").contains("c.unit")),
        "{report:#}"
    );
    assert!(
        report["next"].to_string().contains("c.unit"),
        "offers to rerun c.unit: {report:#}"
    );
}

#[test]
fn a_new_test_file_that_changes_one_checks_command_refuses_only_that_check() {
    let bin = tempfile::tempdir().unwrap();
    let fake_bun = "#!/bin/sh\ntest \"$*\" != --version || { echo v1.4.5; exit; }\n\
                    echo 'bun test v1.4.5 (abc) 1x'\nexit 0\n";
    crate::common::write_script(&bin.path().join("bun"), fake_bun);
    let a = "paths: [a.sh, data/**]\ncustom:\n  unit: { type: test, run: [sh, a.sh], reads: [] }\n";
    let b = format!(
        "language: typescript\npaths: ['b/tests/**', data/**]\nlint: false\nformat: false\n\
         typecheck: false\ntest:\n  unit:\n    tool: bun\n    after: [a.unit]\n    \
         files: ['b/tests/**', '!b/tests/skip/**']\n    env: {{ PATH: '{}:/usr/bin:/bin' }}\n",
        bin.path().display()
    );
    let c = "paths: [c.sh, data/**]\ncustom:\n  unit: { type: test, run: [sh, c.sh], reads: [], after: [b.unit] }\n";
    let project = Project::custom_with(&[
        ("fastgate.yaml", "checks: { fail-fast: true }\n"),
        ("boundaries/a.yaml", a),
        ("boundaries/b.yaml", &b),
        ("boundaries/c.yaml", c),
    ]);
    project.sample.machine(ONE_THREAD);
    project.write("b/tests/one.test.ts", "");
    project.write("b/tests/skip/skip.test.ts", "");
    project.write("a.sh", "echo a >> 'GIT/ran'\ntouch b/tests/two.test.ts\n");
    project.write("c.sh", "echo c >> 'GIT/ran'\n");
    commit(project.root(), "bun group with ! exclusion");
    let out = project
        .sample
        .kept_command()
        .args(["run", "--only", "tests", "--json"])
        .output()
        .expect("run");
    let (report, exit) = document(&out);
    assert_eq!(exit, 3, "{report:#}");
    assert_eq!(target(&report, "a.unit")["status"], "passed", "{report:#}");
    assert_eq!(target(&report, "b.unit")["status"], "not_run", "{report:#}");
    assert_eq!(target(&report, "c.unit")["status"], "passed", "{report:#}");
    let diags = report["diagnostics"].as_array().unwrap();
    assert!(
        diags
            .iter()
            .any(|d| d["code"] == "FG9013" && d["cause"].as_str().unwrap_or("").contains("b.unit")),
        "{report:#}"
    );
}

#[test]
fn a_new_file_that_selects_another_check_warns_once_and_passes() {
    let d = command_of("d.sh, d/**").replace("[sh, note]", "[sh, d.sh]");
    let edit = "if [ -f .git/arm ]; then echo new > d/new.txt; fi\n";
    let project = ordered_sharing(&[("boundaries/d.yaml", &d)], edit, "");
    project.write("d.sh", "echo d >> 'GIT/ran'\n");
    project.write("d/init.txt", "init\n");
    commit(project.root(), "four lanes");
    seed_all(&project, 4);
    fs::write(project.root().join(".git/arm"), "1").unwrap();
    project.write(OPENED, "B");
    let before = project.ran();
    let (report, exit) = changed(&project);
    assert_eq!(exit, 0, "{report:#}");
    assert_eq!(project.ran(), before + 3, "a, b, c ran, not d: {report:#}");
    let warns: Vec<_> = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| {
            d["severity"] == "warning" && d["cause"].as_str().unwrap_or("").contains("d.unit")
        })
        .collect();
    assert_eq!(warns.len(), 1, "warned once for d.unit: {report:#}");
}

#[test]
fn a_waiting_check_whose_source_changed_runs_with_new_content_and_keeps_its_pass() {
    let edit = "if [ -f .git/arm ]; then echo v2 > c_data.txt; fi\n";
    let read_c = "cat c_data.txt > .git/c_saw\n";
    let project = ordered_sharing(&[], edit, read_c);
    let c_yaml = format!(
        "{}    after: [b.unit]\n",
        command_of("c.sh, c_data.txt, data/**").replace("[sh, note]", "[sh, c.sh]")
    );
    project.write(".fastgate/boundaries/c.yaml", &c_yaml);
    project.write("c_data.txt", "v1\n");
    commit(project.root(), "c reads c_data.txt");
    seed_all(&project, 3);
    fs::write(project.root().join(".git/arm"), "1").unwrap();
    project.write(OPENED, "B");
    let (report, exit) = changed(&project);
    assert_eq!(exit, 0, "{report:#}");
    assert_eq!(
        fs::read_to_string(project.root().join(".git/c_saw")).unwrap(),
        "v2\n"
    );
    let before = project.ran();
    let out = project
        .sample
        .kept_command()
        .args(["run", "--json", "c.unit"])
        .output()
        .expect("run c.unit");
    let (reused, exit) = document(&out);
    assert_eq!(
        (exit, project.ran()),
        (0, before),
        "pass kept for v2: {reused:#}"
    );
    assert!(!target(&reused, "c.unit")["reused"].is_null(), "{reused:#}");
}

//! What a pass of tests counts besides the code: the files of the boundary, what `reads` and `looks`
//! name, and what the build read. An edit to one of them runs the tests again, and any other edit
//! keeps the pass. `reads` only adds: it takes no file of the boundary away.

use super::Project;
use crate::common::assert_reused;
use serde_json::Value;

mod build_scripts;
mod doctests;
mod go;
mod ignored;
mod links;
mod looks;
#[cfg(target_os = "linux")]
mod python;
#[cfg(target_os = "linux")]
mod web;
mod whose;

const CODE: &str = ".fastgate/boundaries/code.yaml";
const UNIT: &str = "code.unit";
/// A group whose tests read the data file.
const READS: &str = "programs: [lib], reads: [data/**]";
/// A group that says nothing of what its tests read.
const SILENT: &str = "programs: [lib]";

/// The file of a boundary with `paths` whose one group of tests has the settings `group`.
fn boundary(paths: &str, group: &str) -> String {
    format!(
        "language: rust\npaths: {paths}\nlint: false\nformat: false\ntypecheck: false\n\
         case-limit: 30s\ntest:\n  unit: {{ {group} }}\n"
    )
}

/// [`boundary`] of the whole project.
fn whole(group: &str) -> String {
    boundary("['**']", group)
}

/// Package `a` reads a data file outside its own folder and fails when it does not say `ok`.
const READS_DATA: &str = "assert_eq!(std::fs::read_to_string(format!(\"{root}/data/input.txt\")).unwrap().trim(), \"ok\");";

/// A statement for package `a`'s test that fails unless the file at `path` says `ok`.
fn reads_ok(path: &str) -> String {
    format!(
        "assert_eq!(std::fs::read_to_string(format!(\"{{root}}/{path}\")).unwrap().trim(), \"ok\");"
    )
}

impl Project {
    /// Writes the package `name` with `top` above its test and `body` inside it, where `root` is the
    /// project's folder. The test notes the package's name.
    fn package(&self, name: &str, top: &str, body: &str) {
        let manifest = format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n");
        self.write(&format!("crates/{name}/Cargo.toml"), &manifest);
        let test = format!(
            "{top}\n#[test]\nfn noted() {{\n    use std::io::Write;\n    \
             let root = concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../..\");\n    \
             let mut log = std::fs::OpenOptions::new().create(true).append(true)\n        \
             .open(\"NOTES/log\").unwrap();\n    \
             log.write_all(b\"{name}\\n\").unwrap();\n    {body}\n}}\n"
        );
        self.write(&format!("crates/{name}/src/lib.rs"), &test);
    }

    fn append(&self, path: &str, text: &str) {
        let old = std::fs::read_to_string(self.root().join(path)).expect("a file");
        self.write(path, &format!("{old}{text}"));
    }

    /// Makes the link `path` that leads to `to`, in the place of an earlier one.
    fn link(&self, path: &str, to: &str) {
        let path = self.root().join(path);
        let _ = std::fs::remove_file(&path);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
        std::os::unix::fs::symlink(to, path).expect("a link");
    }

    fn remove(&self, path: &str) {
        std::fs::remove_file(self.root().join(path)).expect("removed");
    }
}

/// Two packages of one workspace. `a` reads a data file outside its folder, and `b` is built from a
/// document outside every package, which only the compiler names. `code` is the file of the boundary.
fn project(code: &str) -> Project {
    project_with(code, |_| {})
}

/// [`project`], shaped further by `shape` before the commit.
fn project_with(code: &str, shape: impl FnOnce(&Project)) -> Project {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (CODE, code),
        (".gitignore", "/target\n"),
        (
            "Cargo.toml",
            "[workspace]\nresolver = '3'\nmembers = ['crates/a', 'crates/b']\n",
        ),
        (
            "Cargo.lock",
            "version = 4\n\n[[package]]\nname = 'a'\nversion = '0.1.0'\n\n\
             [[package]]\nname = 'b'\nversion = '0.1.0'\n",
        ),
        ("data/input.txt", "ok\n"),
        ("docs/notes.md", "notes\n"),
        ("docs/included.md", "ok\n"),
    ]);
    project.package("a", "", READS_DATA);
    project.package(
        "b",
        "const DOC: &str = include_str!(\"../../../docs/included.md\");",
        "assert_eq!(DOC.trim(), \"ok\");",
    );
    shape(&project);
    project.commit("two packages");
    project
}

/// The exit and the report of a run, and the packages whose tests ran in it.
fn run(project: &Project) -> (i32, Value, Vec<String>) {
    let (report, exit) = project.ask(&["run", UNIT]);
    let mut packages = project.noted();
    packages.sort();
    (exit, report, packages)
}

/// The report, and the log of its check, where a failure's own words lie.
fn said(report: &Value) -> String {
    let log = report["targets"][0]["log"].as_str();
    let log = log.and_then(|path| std::fs::read_to_string(path).ok());
    format!("{report:#}\n{}", log.unwrap_or_default())
}

/// A run that keeps no pass, and is green.
#[track_caller]
fn ran(project: &Project) -> Value {
    let (exit, report, packages) = run(project);
    assert_eq!(exit, 0, "{}", said(&report));
    // A test that ran twice did so for a reason that only the log names.
    assert_eq!(packages, ["a", "b"], "{}", said(&report));
    report
}

#[track_caller]
fn kept(project: &Project) {
    let (exit, report, packages) = run(project);
    assert_eq!(exit, 0, "{report:#}");
    assert!(packages.is_empty(), "{packages:?} ran: {report:#}");
    assert_reused(&report, &[UNIT]);
}

/// The pass names every file that the tests read. The watch on a run also counts an ignored file
/// that nothing names, and says so, which would hide that a name was lost.
#[track_caller]
fn names_every_read(report: &Value) {
    let found = report["diagnostics"].as_array().expect("diagnostics");
    let watched = found.iter().any(|it| it["code"] == "FG2048");
    assert!(!watched, "only the watch counts a file: {report:#}");
}

/// A run after an edit that the tests read: it keeps no pass and fails, for `because` alone: an
/// assertion's or a compiler's own words. Gives the exit.
#[track_caller]
fn fails_with(project: &Project, because: &str) -> i32 {
    let (exit, report, _) = run(project);
    let state = &report["targets"][0]["cache"]["state"];
    assert_ne!(state, "reused", "no failure with `{because}`: {report:#}");
    assert!(matches!(exit, 1 | 3), "{report:#}");
    let said = said(&report);
    assert!(
        said.contains(because),
        "it failed for something else than `{because}`: {said}"
    );
    exit
}

/// After an edit that breaks package `a`'s test, a run starts that test and fails.
#[track_caller]
fn breaks_a(project: &Project) {
    let (exit, report, packages) = run(project);
    let started = packages.iter().any(|name| name == "a");
    assert!(
        started,
        "a pass was kept after an edit that a test reads: {report:#}"
    );
    assert_ne!(exit, 0, "{report:#}");
}

#[test]
fn an_edit_that_no_test_reads_keeps_the_pass_and_any_other_runs_them() {
    let project = project(&whole(READS));
    ran(&project);
    kept(&project);

    project.write("docs/notes.md", "other notes\n");
    kept(&project);

    project.write("docs/included.md", "changed\n");
    fails_with(&project, "left: \"changed\"");
    // The build's own record of the document answers for it. So nobody can say which text the failure
    // was over, and it ended the pass over the first one too.
    project.write("docs/included.md", "ok\n");
    ran(&project);
    kept(&project);

    project.write("crates/b/src/extra.txt", "a new file in a package\n");
    ran(&project);
    kept(&project);
    project.write("docs/new.md", "a new document\n");
    kept(&project);

    project.write("data/input.txt", "broken\n");
    fails_with(&project, "left: \"broken\"");
    // Undone, the edit leaves the checkout as a pass proved it.
    project.write("data/input.txt", "ok\n");
    kept(&project);
}

/// `docs/notes.md` counts once `reads` names it, and what `reads` leaves unsaid still counts by the
/// boundary.
#[test]
fn a_document_counts_as_soon_as_reads_names_it() {
    let project = project(&whole(SILENT));
    ran(&project);
    kept(&project);
    project.write("docs/notes.md", "other notes\n");
    kept(&project);
    for reads in ["[docs/**]", "['**']"] {
        project.write(CODE, &whole(&format!("{SILENT}, reads: {reads}")));
        project.commit("the tests read the documents");
        ran(&project);
        kept(&project);
        project.write("docs/notes.md", &format!("notes under {reads}\n"));
        ran(&project);
        kept(&project);
    }
    project.write("data/input.txt", "broken\n");
    fails_with(&project, "left: \"broken\"");
}

#[test]
fn a_wrapper_from_the_checkout_counts() {
    let project = project_with(&whole(READS), |project| {
        // The programs run in their package's folder, so the wrapper has its full path.
        let wrapper = project.root().join("scripts/wrap.sh");
        project.write("scripts/wrap.sh", "exec \"$@\"\n");
        project.append(CODE, &format!("wrap: [sh, '{}']\n", wrapper.display()));
    });
    ran(&project);
    kept(&project);
    project.write("scripts/wrap.sh", "# reads what it likes\nexec \"$@\"\n");
    ran(&project);
    kept(&project);
}

/// A run of the whole project and one of the changes must select the group from a previous pass,
/// without the user naming it. Restore green between edits so an earlier failure cannot force the
/// other one to run.
#[cfg(target_os = "linux")]
fn loaded_edit(project: &Project, target: &str, file: &str, bad: &str) {
    let good = std::fs::read_to_string(project.root().join(file)).unwrap();
    let mut wrong = Vec::new();
    for words in [&["run"][..], &["run", "--delta", "HEAD"]] {
        project.write(file, bad);
        let (report, exit) = project.ask(words);
        if exit != 1 {
            wrong.push(format!("{words:?} gave {exit}: {}", report["diagnostics"]));
        }
        project.write(file, &good);
        let (report, exit) = project.ask(&["run", target]);
        assert_eq!(exit, 0, "{report}");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

//! A test whose program and reads did not change keeps its pass when another program rebuilt.

mod around;
mod lane;
mod made;
mod red;
mod review;

use super::project::{CONFIG, Project, passes};
use std::fs;

/// Two test programs that link one static library and take one object of it each, so an edit to
/// one part changes one program's bytes. `b` runs in a folder of its own, beside a copy of
/// `data.txt`. Each program notes its name in the file `RAN` names when it runs.
pub(super) const LISTS: &str = "
cmake_minimum_required(VERSION 3.15)
project(fixture C)
enable_testing()
add_library(parts part_a.c part_b.c)
add_executable(test_a test_a.c)
target_link_libraries(test_a parts)
add_executable(test_b test_b.c)
target_link_libraries(test_b parts)
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/a)
configure_file(data.txt ${CMAKE_BINARY_DIR}/b/data.txt COPYONLY)
add_test(NAME a COMMAND test_a WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/a)
add_test(NAME b COMMAND test_b WORKING_DIRECTORY ${CMAKE_BINARY_DIR}/b)
";

pub(super) fn test(name: &str) -> String {
    format!(
        "#include <stdio.h>\n#include <stdlib.h>\nint part_{name}(void);\n\
         int main(void) {{\n  FILE *ran = fopen(getenv(\"RAN\"), \"a\");\n  \
         fputs(\"{name}\\n\", ran);\n  fclose(ran);\n  return part_{name}() == 1 ? 0 : 1;\n}}\n"
    )
}

pub(super) struct Programs {
    pub project: Project,
    pub ran: std::path::PathBuf,
}

impl Programs {
    pub(super) fn new(table: Option<&str>) -> Option<Self> {
        let (a, b) = (test("a"), test("b"));
        let mut files = vec![
            ("CMakeLists.txt", LISTS),
            ("part_a.c", "int part_a(void) { return 1; }\n"),
            ("part_b.c", "int part_b(void) { return 1; }\n"),
            ("test_a.c", a.as_str()),
            ("test_b.c", b.as_str()),
            ("data.txt", "1\n"),
            ("notes/b.txt", "1\n"),
        ];
        files.extend(table.map(|table| (".fastgate/reads.toml", table)));
        let project = Project::new(&files)?;
        let ran = project.tools.path().join("ran");
        let programs = Self { project, ran };
        programs.config(CONFIG, "");
        Some(programs)
    }

    /// Writes the target's config: `base` with the variables the programs read and `more`.
    pub(super) fn config(&self, base: &str, more: &str) {
        let ran = self.ran.display();
        let config = format!("{base}env = {{ RAN = '{ran}'{more} }}\n");
        self.project
            .write("fastgate.toml", &crate::common::bounded(config));
    }

    /// The tests that ran in a run of the target, which passes.
    pub(super) fn ran(&self, args: &[&str]) -> Vec<String> {
        passes(&self.run(args));
        self.said()
    }

    /// A run of the target, whatever its result.
    pub(super) fn run(&self, args: &[&str]) -> (serde_json::Value, i32) {
        let _ = fs::remove_file(&self.ran);
        self.project.run(&[&["c"], args].concat())
    }

    /// The tests that ran in the last run.
    pub(super) fn said(&self) -> Vec<String> {
        let said = fs::read_to_string(&self.ran).unwrap_or_default();
        let mut ran: Vec<String> = said.lines().map(str::to_owned).collect();
        ran.sort();
        ran
    }

    /// The hints of `fastgate check`.
    fn check_hints(&self) -> String {
        let mut command = self.project.sample.kept_command();
        let root = self.project.sample.dir.path();
        let out = command.current_dir(root).args(["check", "--json"]).output();
        let out = out.expect("run fastgate");
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("a JSON document");
        doc["hints"].to_string()
    }

    pub(super) fn edit(&self, name: &str, text: &str) {
        self.project.write(name, text);
    }
}

pub(super) const EVERY: &str = "[cmake]\n\"*\" = []\n";

/// Edits that change each part's code, so the programs that take the part change their bytes. An
/// edit that the compiler folds away, such as `2 - 1` for `1`, changes no program.
pub(super) const CHANGED_A: &str = "int part_a(void) { volatile int one = 1; return one; }\n";
const CHANGED_B: &str = "int part_b(void) { volatile int one = 1; return one; }\n";

#[test]
fn a_program_the_edit_does_not_reach_keeps_its_pass() {
    let Some(programs) = Programs::new(Some(EVERY)) else {
        return;
    };
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    let hints = programs.check_hints();
    assert!(hints.contains("`test_a`, `test_b` name no file"), "{hints}");
    programs.edit("part_a.c", CHANGED_A);
    assert_eq!(
        programs.ran(&[]),
        ["a"],
        "only the program the edit changed runs"
    );
    programs.edit("part_b.c", CHANGED_B);
    assert_eq!(
        programs.ran(&["--no-cache"]),
        ["a", "b"],
        "--no-cache keeps no pass"
    );
}

#[test]
fn a_program_no_entry_vouches_for_runs_after_every_edit() {
    let Some(programs) = Programs::new(Some("[cmake]\ntest_a = []\n")) else {
        return;
    };
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    programs.edit("part_a.c", CHANGED_A);
    assert_eq!(
        programs.ran(&[]),
        ["a", "b"],
        "b has no entry of its own and no \"*\""
    );
    let Some(bare) = Programs::new(None) else {
        return;
    };
    assert_eq!(bare.ran(&[]), ["a", "b"]);
    bare.edit("part_a.c", CHANGED_A);
    assert_eq!(bare.ran(&[]), ["a", "b"], "a project with no table");
}

#[test]
fn a_change_in_a_program_s_working_folder_runs_it() {
    let Some(programs) = Programs::new(Some(EVERY)) else {
        return;
    };
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    programs.edit("data.txt", "2\n");
    assert_eq!(programs.ran(&[]), ["b"], "the copy in b's folder changed");
}

#[test]
fn a_promised_read_runs_the_program_that_reads_it() {
    let table = "[cmake]\n\"*\" = []\ntest_b = [\"notes/**\"]\n";
    let Some(programs) = Programs::new(Some(table)) else {
        return;
    };
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    programs.edit("notes/b.txt", "2\n");
    assert_eq!(programs.ran(&[]), ["b"]);
    programs.edit("notes/new.txt", "1\n");
    assert_eq!(
        programs.ran(&[]),
        ["a", "b"],
        "a file that came counts by its name for each"
    );
}

#[test]
fn a_test_tied_to_another_by_a_fixture_always_runs() {
    let Some(programs) = Programs::new(Some(EVERY)) else {
        return;
    };
    let tied = format!("{LISTS}set_tests_properties(b PROPERTIES FIXTURES_REQUIRED f)\n");
    programs.edit("CMakeLists.txt", &tied);
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    programs.edit("part_a.c", CHANGED_A);
    assert_eq!(programs.ran(&[]), ["a", "b"]);
}

#[test]
fn a_changed_library_that_a_program_loads_runs_it() {
    let Some(programs) = Programs::new(Some(EVERY)) else {
        return;
    };
    let shared = LISTS.replace("add_library(parts ", "add_library(parts SHARED ");
    programs.edit("CMakeLists.txt", &shared);
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    programs.edit("part_a.c", CHANGED_A);
    assert_eq!(
        programs.ran(&[]),
        ["a", "b"],
        "both load the library the edit changed"
    );
}

/// `a` leaves a file in `b`'s folder while `b` runs, and the file is gone again by the next run.
/// `b`'s folder before that run is the folder `b`'s first run started from, but not the one it
/// ran beside, so that run's pass is not kept.
#[test]
fn a_test_that_writes_into_another_s_folder_keeps_it_from_storing_a_pass() {
    let Some(programs) = Programs::new(Some(EVERY)) else {
        return;
    };
    let writes = test("a").replace(
        "  fclose(ran);\n",
        "  fclose(ran);\n  fclose(fopen(\"../b/left\", \"a\"));\n",
    );
    programs.edit("test_a.c", &writes);
    let (doc, _) = programs.run(&[]);
    assert_eq!(programs.said(), ["a", "b"], "{doc:#}");
    let log = std::fs::read_to_string(doc["targets"][0]["log"].as_str().expect("a log"))
        .expect("the log");
    let why = log
        .lines()
        .find(|line| line.contains("changed while the tests ran"))
        .unwrap_or_default();
    assert!(
        why.contains("<build>/b") && why.contains("left"),
        "the log names the file: {log}"
    );
    for folder in programs.project.folders() {
        let _ = fs::remove_file(folder.join("build/b/left"));
    }
    programs.edit("part_a.c", CHANGED_A);
    assert_eq!(
        programs.ran(&[]),
        ["a", "b"],
        "b's folder changed while it ran"
    );
}

#[test]
fn external_service_state_bypasses_ctest_results_but_keeps_the_build_cache() {
    service(false);
}

#[test]
fn service_guard_before_ctest_inspection() {
    service(true);
}

fn service(early: bool) {
    let Some(programs) = Programs::new(Some(EVERY)) else {
        return;
    };
    let folder = programs.project.tools.path();
    let _ = crate::common::fixture::container_step(folder);
    let root = programs.project.sample.dir.path();
    let _ = fs::remove_file(root.join("fastgate.toml"));
    let _ = fs::remove_dir_all(root.join(".fastgate/boundaries"));
    let extra_env = if early {
        "    env:\n      PATH: '/usr/bin:/bin'\n"
    } else {
        ""
    };
    crate::common::write(root, ".fastgate/fastgate.yaml", "");
    crate::common::write(
        root,
        ".fastgate/resources/service.yaml",
        &format!(
            "services:\n  main:\n    run: ['{}/docker', run, 'fixture:1']\n    \
             refresh: ['{}/docker', run, 'fixture:1']\n    reads: []\n    \
             cleanup: ['true']\n{extra_env}",
            folder.display(),
            folder.display()
        ),
    );
    crate::common::write(
        root,
        ".fastgate/boundaries/fixture.yaml",
        &format!(
            "paths: ['**']\nlanguage: c\ntest:\n  c:\n    case-limit: 20s\n    \
             resources: [service.main]\n    env:\n      RAN: '{}'\n",
            programs.ran.display()
        ),
    );
    let source = test("a").replace(
        "return part_a()",
        &format!(
            "FILE *response = fopen(\"{}\", \"r\"); if (!response || fgetc(response) != 'g') return 1; return part_a()",
            folder.join("response").display()
        ),
    );
    programs.edit("test_a.c", &source);
    crate::common::commit(root, "require a service");
    let run = || {
        let _ = fs::remove_file(&programs.ran);
        programs.project.run(&["fixture.c"])
    };
    let (first, exit) = run();
    assert_eq!(exit, 0, "{first}");
    assert_eq!(programs.said(), ["a", "b"]);
    let reason = if early { "PATH" } else { "docker" };
    assert!(
        first["targets"][0]["cache"].to_string().contains(reason),
        "{first}"
    );
    fs::write(folder.join("image"), "bad").unwrap();
    let (doc, exit) = run();
    assert_eq!(fs::read_to_string(folder.join("response")).unwrap(), "bad");
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["cases"]["failed"], 1, "{doc}");
    // CTest retries the failed case once. Neither executable was rebuilt.
    assert_eq!(programs.said(), ["a", "a", "b"]);
    assert!(programs.project.compiled().is_empty());
}

//! A Go group keeps its pass after an edit that none of its test programs is built from or reads: a
//! document outside every package. An edit that one of them reads runs it again: a file that `reads`
//! names, tracked or ignored, a file of a package, the module's `go.mod`, a file that Git ignores and
//! a package embeds, and the programs that Go starts. A group built from C, SWIG or assembly code,
//! whose headers Go's build cache does not see, keeps no pass.

use super::{Project, names_every_read};
use crate::common::{assert_reused, document, go_seed, target};
use serde_json::Value;

mod native;

const FILE: &str = ".fastgate/boundaries/module.yaml";
const UNIT: &str = "module.unit";

/// The file of the boundary. Its tests read the data file, and they have `flags` in `GOFLAGS` and
/// the lines `more` among their variables.
fn config(flags: &str, more: &str) -> String {
    format!(
        "language: go\npaths: ['**']\nenv:\n  GOENV: 'off'\n  GOFLAGS: '{flags}'\n  \
         GOTOOLCHAIN: local\n  CGO_ENABLED: '1'\n{more}\
         test:\n  unit: {{ parallel: true, reads: [data/**] }}\n"
    )
}

/// Package `a` fails unless the data file outside its folder says `ok`.
const A_TEST: &str = r#"package a
import ("os"; "strings"; "testing")
func TestData(t *testing.T) {
    for _, path := range []string{READS} {
        said, err := os.ReadFile(path)
        if err != nil || strings.TrimSpace(string(said)) != "ok" { t.Fatal(path, string(said), err) }
    }
}
"#;

const B_TEST: &str = "package b\nimport \"testing\"\nfunc TestPlain(t *testing.T) {}\n";

/// Package `a`'s test, reading each of `paths`, relative to its folder.
fn a_test(paths: &[&str]) -> String {
    let quoted: Vec<String> = paths.iter().map(|path| format!("{path:?}")).collect();
    A_TEST.replace("READS", &quoted.join(", "))
}

/// A module with packages `a` and `b` and nothing at its root, shaped further by `shape` before the
/// commit.
fn project(shape: impl FnOnce(&Project)) -> Project {
    let project = Project::of(
        go_seed::sample(),
        &[
            (".fastgate/fastgate.yaml", ""),
            (FILE, &config("", "")),
            ("go.mod", "module example.test/m\n\ngo 1.24\n"),
            ("a/a_test.go", &a_test(&["../data/input.txt"])),
            ("b/b_test.go", B_TEST),
            ("data/input.txt", "ok\n"),
            ("docs/notes.md", "notes\n"),
        ],
    );
    shape(&project);
    // The project is committed, and a case that shapes it no further has nothing new.
    if !fastgate_base::test_git::git(project.root(), &["status", "--porcelain"]).is_empty() {
        project.commit("a module");
    }
    go_seed::fill_project(&project.sample);
    project
}

/// The exit and the report of a run of the tests, and whether it reused their pass.
fn run(project: &Project) -> (i32, Value, bool) {
    let mut command = project.sample.kept_command();
    // No `GOCACHE` is set, so Go uses fastgate's own cache of the project. It starts with the
    // standard library, but a compiler of the group's own builds that again.
    command.env(crate::common::LIGHT_JOBS.0, "1024");
    for name in ["GOCACHE", "GOCACHEPROG", "GOFLAGS"] {
        command.env_remove(name);
    }
    let out = command.args(["run", UNIT, "--json"]).output();
    let (doc, exit) = document(&out.expect("run fastgate"));
    let reused = !target(&doc, UNIT)["reused"].is_null();
    (exit, doc, reused)
}

#[track_caller]
fn ran(project: &Project) -> Value {
    let (exit, doc, reused) = run(project);
    assert_eq!(exit, 0, "{doc}");
    assert!(!reused, "the edit kept the pass: {doc}");
    doc
}

#[track_caller]
fn kept(project: &Project) {
    let (exit, doc, _) = run(project);
    assert_eq!(exit, 0, "{doc}");
    assert_reused(&doc, &[UNIT]);
}

/// After an edit that breaks a test, a run starts the tests and fails, for `because` alone.
#[track_caller]
fn broke(project: &Project, because: &str) {
    let (exit, doc, reused) = run(project);
    assert!(!reused, "a pass was kept after an edit a test reads: {doc}");
    assert!(matches!(exit, 1 | 3), "{doc}");
    let log = target(&doc, UNIT)["log"]
        .as_str()
        .map(std::fs::read_to_string);
    let said = format!("{doc}\n{}", log.and_then(Result::ok).unwrap_or_default());
    assert!(
        said.contains(because),
        "the run did not fail because of `{because}`: {said}"
    );
}

#[test]
fn an_edit_that_no_go_test_reads_keeps_the_pass_and_any_other_runs_them() {
    let project = project(|_| {});
    ran(&project);
    // Each of the two packages holds only a test, so Go compiles that and its test main, and takes
    // the standard library from the cache that [`project`] filled.
    let cache = go_seed::project_cache(&project.sample);
    assert!(cache.join("README").is_file(), "Go did not use the cache");
    assert_eq!(go_seed::compiled_in(&cache), 4);
    kept(&project);
    project.write("docs/notes.md", "other notes\n");
    kept(&project);

    project.write("b/extra.txt", "a new file in a package\n");
    ran(&project);
    kept(&project);
    project.write("docs/new.md", "a new document\n");
    kept(&project);
    // The module's file sets the language version its code builds with.
    project.write("go.mod", "module example.test/m\n\ngo 1.25\n");
    ran(&project);
}

#[test]
fn a_file_that_a_go_test_reads_outside_its_package_counts_once_reads_names_it() {
    // The module lies below the project's folder, and the data outside the module. Git ignores the
    // whole `fixtures` folder, and `local.txt` beside a tracked file.
    let project = project(|project| {
        let config = config("", "").replace("[data/**]", "[data/**, fixtures/**]");
        project.write(FILE, &config);
        let (root, module) = (project.root(), project.root().join("mod"));
        std::fs::create_dir(&module).expect("a folder");
        for part in ["go.mod", "a", "b"] {
            std::fs::rename(root.join(part), module.join(part)).expect("moved");
        }
        project.append(".gitignore", "/fixtures/\n/data/local.txt\n");
        project.write("fixtures/gen.txt", "ok\n");
        project.write("data/local.txt", "ok\n");
        let reads = [
            "../../data/input.txt",
            "../../data/local.txt",
            "../../fixtures/gen.txt",
        ];
        project.write("mod/a/a_test.go", &a_test(&reads));
    });
    names_every_read(&ran(&project));
    kept(&project);
    project.write("docs/notes.md", "other notes\n");
    kept(&project);
    project.write("data/input.txt", "broken\n");
    broke(&project, "input.txt broken");
    // Undone, the edit leaves the checkout as a pass proved it.
    project.write("data/input.txt", "ok\n");
    kept(&project);
    project.write("data/local.txt", "broken\n");
    broke(&project, "local.txt broken");
    project.write("data/local.txt", "ok\n");
    project.write("fixtures/gen.txt", "broken\n");
    broke(&project, "gen.txt broken");
}

#[test]
fn a_go_group_without_reads_counts_the_files_of_its_boundary() {
    let project = project(|project| {
        let silent = config("", "").replace(", reads: [data/**]", "");
        project.write(FILE, &silent);
    });
    ran(&project);
    kept(&project);
    project.write("docs/notes.md", "other notes\n");
    kept(&project);
    project.write("data/input.txt", "broken\n");
    broke(&project, "input.txt broken");
}

#[test]
fn an_ignored_file_that_a_package_embeds_counts_by_content() {
    let project = project(|project| {
        project.append(".gitignore", "/e/dist/\n");
        project.write("e/dist/app.txt", "good\n");
        let code = "package e\nimport _ \"embed\"\n//go:embed dist/app.txt\nvar App string\n";
        project.write("e/e.go", code);
        let test = "package e\nimport (\"strings\"; \"testing\")\n\
                    func TestApp(t *testing.T) { if strings.TrimSpace(App) != \"good\" { t.Fatal(App) } }\n";
        project.write("e/e_test.go", test);
    });
    ran(&project);
    kept(&project);
    project.write("docs/notes.md", "other notes\n");
    kept(&project);
    project.write("e/dist/app.txt", "bad\n");
    broke(&project, "e_test.go:3: bad");
    project.write("e/dist/app.txt", "good\n");
    kept(&project);
}

#[test]
fn a_profile_that_goflags_names_counts_by_content() {
    let project = project(|project| {
        project.write(FILE, &config("-pgo=profiles/cpu.pprof", ""));
        // Go reads an empty file as a profile with no samples.
        project.write("profiles/cpu.pprof", "");
    });
    go_seed::fill_project_with(&project.sample, go_seed::Library::Profiled);
    ran(&project);
    kept(&project);
    project.write("docs/notes.md", "other notes\n");
    kept(&project);
    project.write("profiles/cpu.pprof", "not a profile\n");
    broke(&project, "error parsing profile");
}

/// Package `a` fails unless Go stamped its program with a checkout that has no edits.
const CLEAN_TEST: &str = r#"package a
import ("runtime/debug"; "testing")
func TestClean(t *testing.T) {
    info, ok := debug.ReadBuildInfo()
    if !ok { t.Fatal("no build info") }
    stamped := false
    for _, setting := range info.Settings {
        if setting.Key == "vcs.modified" {
            stamped = true
            if setting.Value != "false" { t.Fatal(setting) }
        }
    }
    if !stamped { t.Fatal("no Git stamp") }
}
"#;

#[test]
fn a_go_group_whose_programs_hold_the_git_state_never_keeps_its_pass() {
    let project = project(|project| {
        project.write(FILE, &config("-buildvcs=true", ""));
        project.write("a/a_test.go", CLEAN_TEST);
    });
    ran(&project);
    project.write("docs/notes.md", "other notes\n");
    broke(&project, "vcs.modified true");
}

/// Package `a` reads `seeds/value.txt`, which Git ignores, through a link to its folder: a link
/// inside a folder of the package that Git ignores, or one that Git tracks.
#[test]
fn an_ignored_file_that_a_test_reads_through_a_link_to_its_folder_counts_by_content() {
    for (link, to, read) in [
        ("a/in", "../seeds", "in/value.txt"),
        ("a/gen/in", "../../seeds", "gen/in/value.txt"),
    ] {
        let project = project(|project| {
            project.append(".gitignore", "/seeds/\n/a/gen/\n");
            project.write("seeds/value.txt", "ok\n");
            project.link(link, to);
            project.write("a/a_test.go", &a_test(&["../data/input.txt", read]));
        });
        names_every_read(&ran(&project));
        kept(&project);
        project.write("seeds/value.txt", "broken\n");
        broke(&project, "value.txt broken");
    }
}

#[test]
fn a_command_whose_import_path_ends_in_test_counts_by_content() {
    let project = project(|project| {
        project.write("cmd/demo.test/main.go", "package main\nfunc main() {}\n");
    });
    ran(&project);
    kept(&project);
    let wrong = "package main\nvar _ int = \"wrong\"\nfunc main() {}\n";
    project.write("cmd/demo.test/main.go", wrong);
    broke(&project, "(untyped string constant) as int value");
}

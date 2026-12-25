//! A project in the files of `.fastgate/` whose recipe builds a Rust program and has it write a
//! source file: its packages say when it runs again, for the type check and for the tests.

use super::made;
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, commit, document};
use serde_json::Value;

const TOOL: &str =
    "fn main() {\n    println!(\"pub fn n() -> u32 {{\\n    {}\\n}}\", used::number());\n}\n";
const SCRIPT: &str =
    "echo made >> GIT/made\ncargo run --quiet --offline -p tool > app/src/made.rs\n";
const APP: &str = "mod made;\npub fn n() -> u32 {\n    made::n()\n}\n\
                   #[test]\nfn small() {\n    assert!(n() < 10);\n}\n";
const RECIPE: &str = "language: rust\npackages: [tool]\nrun:\n  - [sh, seed/made]\n\
                      writes: [app/src/made.rs]\n";
const BOUNDARY: &str = "language: rust\npaths: [app/**]\nrecipes: [numbers]\nlint: false\n\
                        format: false\ntypecheck:\n  recipes: [numbers]\n";

/// The type check asks for a pinned toolchain.
const PIN: &str = include_str!("../../../../../../../rust-toolchain.toml");

struct Project(Sample);

impl Project {
    /// `ignored` are the lines of `.gitignore`.
    fn new(ignored: &str) -> Self {
        let sample = Sample::new();
        let dir = sample.dir.path();
        // The template's own config has the form of before.
        std::fs::remove_dir_all(dir.join(".fastgate")).expect("removed");
        let _ = std::fs::remove_file(dir.join("fastgate.toml"));
        let used = "pub fn number() -> u32 {\n    1\n}\n";
        let crates = [
            ("app", "", APP),
            ("tool", "[dependencies]\nused = { path = '../used' }\n", ""),
            ("used", "", used),
            ("apart", "", ""),
        ];
        write_workspace(dir, &crates);
        std::fs::remove_file(dir.join("tool/src/lib.rs")).expect("a library less");
        let notes = dir.join(".git").to_str().expect("a plain path").to_owned();
        for (path, text) in [
            ("tool/src/main.rs", TOOL),
            ("app/src/made.rs", "pub fn n() -> u32 {\n    0\n}\n"),
            ("seed/made", &SCRIPT.replace("GIT", &notes)),
            ("rust-toolchain.toml", PIN),
            (".gitignore", ignored),
            (
                ".fastgate/fastgate.yaml",
                "checks:\n  variables:\n    keep: [FLAVOUR]\n",
            ),
            (".fastgate/recipes/numbers.yaml", RECIPE),
            (".fastgate/boundaries/app.yaml", BOUNDARY),
        ] {
            sample.write(path, text);
        }
        generate_lockfile(dir);
        commit(dir, "a recipe that builds with Cargo");
        // The type check looks at what changed.
        sample.write("app/src/lib.rs", &format!("{APP}// more\n"));
        Self(sample)
    }

    /// How often the recipe ran for `words`, and the exit.
    fn ask(&self, words: &[&str], flavour: &str) -> ((usize, i32), Value) {
        let mut command = self.0.kept_command();
        let command = command.args(words).arg("--json").env("FLAVOUR", flavour);
        // A gate shares its grant between the type check and a case of 1.5 GiB.
        let command = command.env("FG_TEST_COLD_MEMORY_MIB", "2048");
        let (report, exit) = document(&command.output().expect("the binary runs"));
        ((made(self.0.dir.path()), exit), report)
    }
}

#[test]
fn a_recipe_runs_again_when_the_code_of_its_packages_changed() {
    let project = Project::new("/target\n/app/src/made.rs\n");
    let check = |words: &[&str], flavour: &str, want: (usize, i32), what: &str| {
        let (got, report) = project.ask(words, flavour);
        assert_eq!(got, want, "{what}: {report:#}");
    };
    let (typecheck, test) = (&["typecheck"][..], &["run", "app.unit"][..]);
    check(typecheck, "", (1, 0), "the type check needs its file");
    check(typecheck, "", (0, 0), "nothing changed");
    check(test, "", (0, 0), "the tests take the same file");
    project.0.write("apart/src/lib.rs", "// other\n");
    check(test, "", (0, 0), "a package that it does not use");
    project
        .0
        .write("used/src/lib.rs", "pub fn number() -> u32 {\n    10\n}\n");
    check(typecheck, "", (1, 0), "a package that its program uses");
    check(test, "", (0, 1), "the test sees the new number");
    check(test, "salty", (1, 1), "a variable that the project keeps");
    project
        .0
        .write("used/src/lib.rs", "pub fn number() -> u32 {\n");
    check(typecheck, "", (1, 3), "its program does not compile");
}

#[test]
fn a_file_that_git_tracks_may_change_under_the_checks_that_wait_for_its_recipe() {
    let project = Project::new("/target\n");
    let number = |n: u32| {
        let text = format!("pub fn number() -> u32 {{\n    {n}\n}}\n");
        project.0.write("used/src/lib.rs", &text);
    };
    for (words, n) in [(&["typecheck"][..], 2), (&["gate", "--all"], 3)] {
        number(n);
        let (got, report) = project.ask(words, "");
        assert_eq!(got, (1, 0), "{words:?}: {report:#}");
        let (got, report) = project.ask(words, "");
        assert_eq!(got, (0, 0), "{words:?} again: {report:#}");
    }
}

/// Cargo names no such file before it has built the code, and each of them can take in another one.
#[test]
fn a_file_that_the_code_takes_in_from_outside_its_package_counts_too() {
    let project = Project::new("/target\n/app/src/made.rs\n");
    let check = |edits: &[(&str, &str)], want: usize, what: &str| {
        for (path, text) in edits {
            project.0.write(path, text);
        }
        let (got, report) = project.ask(&["typecheck"], "");
        assert_eq!(got, (want, 0), "{what}: {report:#}");
        let (got, report) = project.ask(&["typecheck"], "");
        assert_eq!(got, (0, 0), "nothing changed after {what}: {report:#}");
    };
    let code = "pub fn number() -> u32 {\n    \
                include!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../data/number\"))\n}\n";
    let edits = [("data/number", "1\n"), ("used/src/lib.rs", code)];
    check(&edits, 1, "code that takes in a file");
    let edits = [
        ("data/more.rs", "2\n"),
        ("data/number", "include!(\"more.rs\")\n"),
    ];
    check(&edits, 1, "the file that it takes in");
    check(&[("data/more.rs", "3\n")], 1, "the file behind that one");
    check(&[("data/other", "3\n")], 0, "a file that nobody takes in");
}

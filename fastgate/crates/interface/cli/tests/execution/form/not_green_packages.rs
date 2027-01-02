//! A Rust target that was red in one package. That package runs again with each later change until it
//! is green, and the others only when a change reaches them.

use super::Project;
use crate::common::cargo::generate_lockfile;
use crate::limits::RUN_MEMORY;

const NAMES: [&str; 3] = ["a", "b", "c"];

/// The case notes its name, and fails while `NOTES/<name>` is there.
fn code(name: &str, more: &str) -> String {
    format!(
        "#[test]\nfn it() {{\n    use std::io::Write;\n    let mut log = std::fs::OpenOptions::new()\
         .create(true).append(true).open(\"NOTES/log\").unwrap();\n    \
         writeln!(log, \"{name}\").unwrap();\n    \
         assert!(!std::path::Path::new(\"NOTES/{name}\").exists());\n}}\n// {more}\n"
    )
}

fn project() -> Project {
    let manifest = |name: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n")
    };
    let boundary = "paths: ['**']\nlanguage: rust\nlint: false\nformat: false\ntypecheck: false\n";
    let workspace = "[workspace]\nmembers = [\"a\", \"b\", \"c\"]\nresolver = \"3\"\n";
    let mut project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/all.yaml", boundary),
        ("Cargo.toml", workspace),
    ]);
    for name in NAMES {
        project.write(&format!("{name}/Cargo.toml"), &manifest(name));
        project.write(&format!("{name}/src/lib.rs"), &code(name, "first"));
    }
    generate_lockfile(project.root());
    project.commit("three packages");
    project.env.push(RUN_MEMORY);
    project
}

impl Project {
    fn edit(&self, name: &str, more: &str) {
        self.write(&format!("{name}/src/lib.rs"), &code(name, more));
    }

    fn fails(&self, name: &str, fails: bool) {
        let mark = self.notes.join(name);
        match fails {
            true => std::fs::write(mark, ""),
            false => std::fs::remove_file(mark),
        }
        .expect("a mark");
    }

    /// Asks `words`, which end with `exit` after the cases of `ran` alone ran.
    #[track_caller]
    fn runs(&self, words: &[&str], exit: i32, ran: &[&str]) {
        let (report, got) = self.ask(words);
        let mut noted = self.noted();
        noted.sort_unstable();
        let ran: Vec<_> = ran.iter().map(|&name| name.to_owned()).collect();
        assert_eq!((got, noted), (exit, ran), "{words:?}: {report:#}");
    }
}

#[test]
fn a_red_package_runs_beside_what_a_change_reaches_until_it_is_green() {
    let project = project();
    project.fails("b", true);
    project.runs(&["run", "--no-fail-fast"], 1, &NAMES);
    project.edit("b", "red");
    project.commit("over a red package");
    // No change leads to anything, and the gate asks for the red package alone.
    project.runs(&["run", "--delta", "HEAD"], 1, &["b"]);
    project.edit("a", "edited");
    project.runs(&["run", "--only", "tests", "--changed", "HEAD"], 0, &["a"]);
    project.edit("a", "edited again");
    project.runs(&["run", "--delta", "HEAD"], 1, &["a", "b"]);
    project.fails("b", false);
    project.edit("b", "repaired");
    project.runs(&["run", "--delta", "HEAD"], 0, &["a", "b"]);
    project.commit("repaired");
    project.runs(&["run", "--delta", "HEAD"], 0, &[]);
    project.edit("a", "again");
    project.runs(&["run", "--delta", "HEAD"], 0, &["a"]);
}

/// The build names no case, so all that the run was over stays asked.
#[test]
fn a_change_that_does_not_build_asks_for_its_own_packages() {
    let project = project();
    project.runs(&["run"], 0, &NAMES);
    project.edit("c", "a comment ends here\nthis is no code");
    project.runs(&["run", "--delta", "HEAD"], 1, &[]);
    project.commit("a package that does not build");
    project.edit("a", "edited");
    project.runs(&["run", "--delta", "HEAD"], 1, &[]);
    project.edit("c", "repaired");
    project.runs(&["run", "--delta", "HEAD"], 0, &["a", "c"]);
    project.commit("repaired");
    project.edit("b", "edited");
    project.runs(&["run", "--delta", "HEAD"], 0, &["b"]);
}

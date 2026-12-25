//! The projects that the examples in the help name. Their config lies in `.fastgate/`, and their
//! one boundary, `api`, has the check `api.unit`.

use super::{Sample, commit, git, write, write_script};
use std::path::Path;

const HOME: &str = "reserve:\n  disk-floor: 0KiB\n";
const SETTINGS: &str = "checks:\n  parallel: true\n";
const PROJECT: &str = "checks:\n  case-limit: 45s\n";
const API: &str = "\
paths: ['**']
custom:
  unit:
    type: test
    run: ['true']
    reads: []
";
/// Each file is one test. Its name is what pytest calls a test.
const CASES: &str = "\
paths: ['**']
custom:
  unit:
    type: test
    each: ['tests/*']
    run: [sh, '{file}']
    reads: []
";
const PYTHON: &str = "\
language: python
root: app
test: {}
";
const TOOLS: &str = "\
tools:
  lint: ruff@0.17.6
  typecheck: mypy@2.4.1
";
const MERGE: &str = "\
merge:
  into: main
  version: [sh, -c, 'echo \"$*\" > VERSION', version, '{base}']
  after: [sh, -c, 'echo next: open the release PR']
";

impl Sample {
    /// A project with one check. A tracked file has changed since `HEAD~1`, and nothing since
    /// `main`, as in every sample.
    pub(crate) fn of_the_examples() -> Self {
        let sample = Self::new();
        sample.take_new_form(API);
        commit(sample.dir.path(), "the config in .fastgate/");
        sample
    }

    /// The same project with two tests, one of which the examples of `run` choose.
    pub(crate) fn of_the_run_examples() -> Self {
        let sample = Self::new();
        for test in ["test_total", "test_none"] {
            let file = format!("tests/test_items.py::{test}");
            write(sample.dir.path(), &file, "true\n");
        }
        sample.take_new_form(CASES);
        commit(sample.dir.path(), "the config in .fastgate/");
        sample
    }

    /// The same project with Python code, and with a linter and a type checker that only pretend
    /// to check. One file has changed since the last commit.
    pub(crate) fn of_the_python_examples() -> Self {
        let sample = Self::python();
        write(sample.dir.path(), "app/pkg/a.py", "value: int = 2\n");
        sample
    }

    /// The Python project with a branch `feature`, checked out in `.worktrees/slot-1`, and a
    /// branch `release` where `feature` began.
    pub(crate) fn of_the_merge_examples() -> Self {
        let sample = Self::python();
        let root = sample.dir.path();
        // fastgate's own commits need a name, which a sample has no global Git config for.
        git(root, &["config", "user.name", "t"]);
        git(root, &["config", "user.email", "t@example.invalid"]);
        write(
            root,
            ".fastgate/fastgate.yaml",
            &format!("{PROJECT}{MERGE}"),
        );
        commit(root, "land on main");
        git(root, &["branch", "release"]);
        let slot = root.join(".worktrees/slot-1");
        let words = ["worktree", "add", "-q", "-b", "feature"];
        git(
            root,
            &[&words[..], &[slot.to_str().expect("UTF-8")]].concat(),
        );
        packages(&slot);
        write(&slot, "app/a.py", "value = 2\n");
        commit(&slot, "the branch's change");
        sample
    }

    fn python() -> Self {
        let sample = Self::new();
        let root = sample.dir.path();
        sample.take_new_form(&format!("{PYTHON}{API}"));
        write(root, ".fastgate/languages/python.yaml", TOOLS);
        write(root, "app/a.py", "value = 1\n");
        write(root, "app/pkg/a.py", "value: int = 1\n");
        write(root, ".gitignore", ".venv/\n/.worktrees/\n");
        packages(root);
        commit(root, "Python code");
        sample
    }

    /// Puts the files of `.fastgate/` in the place of the older ones, in the project, in the
    /// folder of the machine's settings and in the home.
    fn take_new_form(&self, boundary: &str) {
        let root = self.dir.path();
        let home = self.home.path().join("fastgate");
        let gone = |path: &Path| std::fs::remove_file(path).expect("a file in the older form");
        gone(&root.join("fastgate.toml"));
        gone(&root.join(".fastgate-settings/fastgate.toml"));
        gone(&home.join("fastgate.toml"));
        std::fs::remove_dir_all(root.join(".fastgate")).expect("the older boundaries");
        write(root, ".fastgate/fastgate.yaml", PROJECT);
        write(root, ".fastgate/boundaries/api.yaml", boundary);
        write(root, ".fastgate-settings/fastgate.yaml", SETTINGS);
        write(&home, "fastgate.yaml", HOME);
    }
}

/// The checkout's own packages, which Git ignores.
fn packages(checkout: &Path) {
    let folder = checkout.join("app/.venv/bin");
    std::fs::create_dir_all(&folder).expect("the project's packages");
    let ruff = include_str!("../../../../checks/lint/tests/fakes/ruff.sh");
    let mypy = include_str!("../../../../checks/lint/tests/fakes/mypy.sh");
    for (name, text) in [("ruff", ruff), ("mypy", mypy)] {
        write_script(
            &folder.join(name),
            &text.replace(">> calls.log", ">> /dev/null"),
        );
    }
}

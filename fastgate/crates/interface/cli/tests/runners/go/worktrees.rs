//! Worktrees that share Go's saved results. With trimmed paths they build the same test programs, and
//! Go keeps one list of opened files for each program, so the last one to run replaces the list that
//! the others need.

use super::{project, run};
use crate::common::{Sample, commit, fixture, git, write};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Each package reads `data.txt` in its folder in another way. Only `relative` leaves the same list
/// in every run.
const PACKAGES: [(&str, &str); 4] = [
    (
        "absolute",
        "path, err := filepath.Abs(\"data.txt\"); if err != nil { t.Fatal(err) }",
    ),
    (
        "changed",
        "t.Chdir(\".\"); path := filepath.Clean(\"data.txt\")",
    ),
    // Tests side by side ask in another order each time. The time in a name makes that sure.
    (
        "beside",
        "os.Getenv(fmt.Sprint(\"BESIDE_\", time.Now().UnixNano())); path := filepath.Clean(\"data.txt\")",
    ),
    ("relative", "path := filepath.Clean(\"data.txt\")"),
];
/// Those, and the one that reads nothing.
const ALL: u64 = PACKAGES.len() as u64 + 1;

struct Trees {
    sample: Sample,
    two: PathBuf,
    _beside: tempfile::TempDir,
}

/// Go saves no result that read a file this young.
fn grow_old() {
    std::thread::sleep(Duration::from_millis(2300));
}

impl Trees {
    /// A module in two worktrees, each of which has run its tests.
    fn new() -> Self {
        let sample =
            project("package fixture\nimport \"testing\"\nfunc TestQuiet(t *testing.T) {}\n");
        let dir = sample.dir.path();
        for (name, path) in PACKAGES {
            let test = format!(
                "package {name}\nimport (\"fmt\"; \"os\"; \"path/filepath\"; \"testing\"; \"time\")\nvar _ = time.Now\n\
                 func TestReads(t *testing.T) {{\n    {path}\n\
                 \x20   text, err := os.ReadFile(path)\n\
                 \x20   if err != nil || string(text) != \"good\" {{ t.Fatal(err, fmt.Sprint(string(text))) }}\n}}\n"
            );
            write(dir, &format!("{name}/{name}_test.go"), &test);
            write(dir, &format!("{name}/data.txt"), "good");
        }
        commit(dir, "packages that read a file");
        let beside = tempfile::tempdir().expect("a folder");
        let two = beside.path().canonicalize().expect("a folder").join("two");
        let path = two.to_str().expect("a plain path");
        git(dir, &["worktree", "add", "-q", "--detach", path]);
        let trees = Self {
            sample,
            two,
            _beside: beside,
        };
        grow_old();
        for _ in 0..2 {
            trees.run(trees.main(), 0, &[]);
            trees.run(&trees.two, 0, &[]);
        }
        trees
    }

    fn main(&self) -> &Path {
        self.sample.dir.path()
    }

    /// Runs the tests in `dir` and gives how many packages Go answered.
    #[track_caller]
    fn run(&self, dir: &Path, exit: i32, env: &[(&str, &str)]) -> u64 {
        self.run_with(dir, exit, &["--no-fail-fast"], env)
    }

    #[track_caller]
    fn run_with(&self, dir: &Path, exit: i32, args: &[&str], env: &[(&str, &str)]) -> u64 {
        let (doc, code): (Value, _) = run(&self.sample, dir, args, env);
        assert_eq!(code, exit, "{doc}");
        let saved = &doc["targets"][0]["cached_by_go"]["packages"];
        saved.as_u64().unwrap_or_default()
    }
}

#[test]
fn a_run_in_one_worktree_leaves_the_results_of_the_others() {
    let trees = Trees::new();
    for _ in 0..2 {
        assert_eq!(trees.run(trees.main(), 0, &[]), ALL);
        assert_eq!(trees.run(&trees.two, 0, &[]), ALL);
    }
    // `two` runs its tests again and leaves its lists, and not a build of its own.
    write(&trees.two, "absolute/data.txt", "good");
    write(&trees.two, "changed/data.txt", "good");
    write(&trees.two, "beside/data.txt", "good");
    grow_old();
    assert_eq!(trees.run(&trees.two, 0, &[]), ALL - 3);
    assert_eq!(trees.run(trees.main(), 0, &[]), ALL);
}

/// Every way a file is read, so a list that came back never answers for a file that changed.
#[test]
fn a_file_changed_while_another_worktree_ran_fails_its_package_until_it_is_mended() {
    let trees = Trees::new();
    for (name, _) in PACKAGES {
        let data = format!("{name}/data.txt");
        write(trees.main(), &data, "evil");
        grow_old();
        assert_eq!(
            trees.run(&trees.two, 0, &[]),
            ALL,
            "{name}: `two` did not change"
        );
        for _ in 0..2 {
            assert_eq!(
                trees.run(trees.main(), 1, &[]),
                ALL - 1,
                "{name}: a red one stays red"
            );
            assert_eq!(trees.run(&trees.two, 0, &[]), ALL, "{name}");
        }
        write(trees.main(), &data, "good");
        grow_old();
        assert_eq!(
            trees.run(trees.main(), 0, &[]),
            ALL - 1,
            "{name}: only it runs"
        );
        assert_eq!(
            trees.run_with(trees.main(), 0, &["--no-cache"], &[]),
            0,
            "{name}"
        );
    }
}

/// The other worktree leaves its lists after this one took its own back and before Go looks.
#[test]
#[cfg(unix)]
fn worktrees_that_run_at_the_same_time_answer_for_their_own_files() {
    let trees = Trees::new();
    let tools = tempfile::tempdir().expect("tools");
    let two = trees.two.display();
    let body = format!(
        "if [ \"$1\" = test ] && [ \"$(pwd -P)\" != '{two}' ]; then\n\
         (cd '{two}' && \"$real\" \"$@\" > /dev/null) || exit 9\nfi"
    );
    let path = fixture::shim(tools.path(), "go", &body);
    let beside: &[(&str, &str)] = &[("PATH", &path)];
    // At worst the packages with a list of their own run again.
    assert_eq!(trees.run(trees.main(), 0, beside), ALL - 3);
    assert_eq!(trees.run(trees.main(), 0, &[]), ALL);
    write(trees.main(), "absolute/data.txt", "evil");
    grow_old();
    trees.run(trees.main(), 1, beside);
    trees.run(trees.main(), 1, &[]);
    assert_eq!(trees.run(&trees.two, 0, &[]), ALL);

    std::thread::scope(|scope| {
        for _ in 0..3 {
            let red = scope.spawn(|| trees.run(trees.main(), 1, &[]));
            trees.run(&trees.two, 0, &[]);
            red.join().expect("the red worktree stays red");
        }
    });
}

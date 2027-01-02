//! A part named beside the check that runs it runs once, as that part.

use crate::common::{Sample, commit, document};
use serde_json::Value;
use std::fs;
use std::path::Path;

const BOUNDARY: &str = "\
language: go
paths: ['**']
root: [one, two]
lint: false
format: false
typecheck: false
env: { GOENV: 'off', GOFLAGS: '', GOTOOLCHAIN: local }
test:
  unit:
    reads: [data/input.txt]
";

const RECIPE: &str = "run: [cp, data/input.txt, made]\nreads: [data/input.txt]\nwrites: [made]\n";

fn project(with_recipe: bool) -> Sample {
    let mut boundary = BOUNDARY.to_owned();
    let mut files: Vec<(&str, &str)> = Vec::new();
    if with_recipe {
        boundary.push_str("    recipes: [make]\n");
        files.push(("recipes/make.yaml", RECIPE));
    }
    files.push(("boundaries/app.yaml", &boundary));
    let sample = Sample::with_config(&files);
    let root = sample.dir.path();
    let git = root.join(".git");
    for name in ["one", "two"] {
        sample.write(
            &format!("{name}/go.mod"),
            &format!("module example.test/{name}\n\ngo 1.24\n"),
        );
        sample.write(
            &format!("{name}/ok_test.go"),
            &format!(
                "package ok\nimport (\"os\"; \"testing\")\nfunc TestOk(t *testing.T) {{\n\
                 if _, err := os.ReadFile(\"../data/input.txt\"); err != nil {{ t.Fatal(err) }}\n\
                 f, err := os.OpenFile({:?}, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o644)\n\
                 if err != nil {{ t.Fatal(err) }}\n\
                 defer f.Close()\n\
                 if _, err := f.WriteString(\"run\\n\"); err != nil {{ t.Fatal(err) }}\n\
                 }}\n",
                git.join(format!("ran-{name}"))
            ),
        );
    }
    sample.write("data/input.txt", "seed");
    sample.write(".gitignore", "/made\n");
    commit(root, "multi-root boundary");
    sample
}

fn ran_count(root: &Path, part: &str) -> usize {
    let text =
        fs::read_to_string(root.join(".git").join(format!("ran-{part}"))).unwrap_or_default();
    text.lines().count()
}

/// How often part `one` ran in `fastgate run` with `args`, which ends with `exit`, and the report.
#[track_caller]
fn ran(sample: &Sample, args: &[&str], exit: i32) -> (usize, Value) {
    let root = sample.dir.path();
    let before = ran_count(root, "one");
    let mut command = sample.kept_command();
    let out = command
        .args(["run", "--only", "tests", "--json"])
        .args(args)
        .output();
    let (report, ended) = document(&out.expect("the binary runs"));
    assert_eq!(ended, exit, "{args:?}: {report}");
    (ran_count(root, "one") - before, report)
}

/// A target that is named beside the one that runs it as a part runs once, as that part.
#[test]
fn a_target_named_beside_the_one_that_runs_it_runs_once() {
    for with_recipe in [false, true] {
        let sample = project(with_recipe);
        for (round, names) in [["app.unit", "app.unit-one"], ["app.unit-one", "app.unit"]]
            .into_iter()
            .enumerate()
        {
            sample.write("data/input.txt", &format!("{round}"));
            let (count, report) = ran(&sample, &names, 0);
            assert_eq!(count, 1, "{names:?}, recipe={with_recipe}: {report}");
        }
    }
}

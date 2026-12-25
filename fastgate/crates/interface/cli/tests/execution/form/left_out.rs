//! A file that one boundary leaves out with a `!` line, and that another one has.

use super::Project;
use serde_json::Value;

/// It checks the files and folders that it is asked for, and finds nothing in them.
const RUFF: &str = r#"
case "$1" in --version) echo 'ruff 0.17.6'; exit 0 ;; esac
checked=$(for path in "$@"; do [ -e "$path" ] && find "$path" -name '*.py'; done)
case "$*" in *--show-files*) echo "$checked"; exit 0 ;; esac
for file in $checked; do
    echo "[2026-11-29][00:00:00][ruff::diagnostics][DEBUG] Checking: $file" >&2
done
set -- $checked
echo "[2026-11-29][00:00:00][ruff::commands::check][DEBUG] Checked $# files in: 1ms" >&2
echo '[]'
"#;

#[test]
fn a_file_that_a_boundary_leaves_out_is_checked_by_the_one_that_has_it() {
    let boundary = |paths: &str| {
        let look = "custom:\n  look: { type: test, run: ['true'], reads: [] }\n";
        format!(
            "language: python\npaths: [{paths}]\nformat: false\ntypecheck: false\ntest: false\n{look}"
        )
    };
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (
            ".fastgate/boundaries/api.yaml",
            &boundary("api/**, \"!api/gen/**\""),
        ),
        (".fastgate/boundaries/gen.yaml", &boundary("api/gen/**")),
        (
            ".fastgate/languages/python.yaml",
            "tools:\n  lint: { name: ruff, version: 0.17.6, run: [sh, ./tools/ruff] }\n",
        ),
        ("tools/ruff", RUFF),
        ("api/a.py", "a = 1\n"),
        ("api/gen/a.py", "a = 1\n"),
    ]);
    for (file, checked) in [("api/gen/a.py", "gen.lint"), ("api/a.py", "api.lint")] {
        project.write(file, "a = 2\n");
        for words in [
            &["plan", "--rung", "lint", "--changed", "HEAD"][..],
            &["lint"],
            &["gate"],
        ] {
            let (report, exit) = project.ask(words);
            assert_eq!(
                (exit, units(&report)),
                (0, vec![checked]),
                "{words:?}: {report:#}"
            );
        }
        project.commit(file);
    }
}

/// The names of the lints in a report, wherever its command has them.
fn units(report: &Value) -> Vec<&str> {
    let rungs = report["rungs"].as_array().into_iter().flatten();
    let rungs = rungs
        .filter(|rung| rung["name"] == "lint")
        .map(|rung| &rung["details"]);
    let lists = [report]
        .into_iter()
        .chain(rungs)
        .flat_map(|at| [&at["units"], &at["targets"]]);
    let rows = lists.filter_map(Value::as_array).flatten();
    rows.filter_map(|row| row["name"].as_str()).collect()
}

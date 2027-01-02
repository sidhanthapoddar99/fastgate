//! A further run of a tool, and one that asks for the same as the plain run.

use super::{LINTED, PYTHON, RUFF, fixture};
use crate::common::{code, conforms, git};
use serde_json::Value;
use std::fs;

/// The stand-in for Ruff that lists only the files it is asked about.
fn listing_only_its_paths() -> String {
    let ruff = RUFF.replace(
        r#"case "$*" in *--show-files*) printf '%s\n' a.py b.py; exit 0 ;; esac"#,
        r#"case "$*" in *--show-files*)
for f in "$@"; do case "$f" in a.py|b.py) printf '%s\n' "$f" ;; esac; done
exit 0 ;; esac"#,
    );
    assert_ne!(ruff, RUFF);
    ruff
}

fn names(doc: &Value) -> Vec<&str> {
    let units = doc["targets"].as_array().unwrap().iter();
    units.map(|unit| unit["name"].as_str().unwrap()).collect()
}

#[test]
fn a_further_run_that_asks_for_the_same_is_no_second_run() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/ruff"), listing_only_its_paths()).unwrap();
    git(root, &["add", "app/ruff"]);
    let calls = || {
        let log = fs::read_to_string(root.join(".git/calls.log")).unwrap_or_default();
        log.lines().filter(|line| line.contains("a.py")).count()
    };
    let lint = |more: &str, exit: i32| {
        sample.write(PYTHON, &format!("{LINTED}{more}"));
        git(root, &["add", ".fastgate"]);
        git(root, &["commit", "-qm", "configure", "--allow-empty"]);
        fs::write(root.join("app/a.py"), "edited\n").unwrap();
        fs::write(
            root.join("app/b.py"),
            if exit == 0 { "bad\n" } else { "bad edit\n" },
        )
        .unwrap();
        let before = calls();
        let (doc, out) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
        assert_eq!(code(&out), exit, "{doc}");
        conforms(&sample, &["run"], &doc);
        fs::write(root.join("app/a.py"), "original\n").unwrap();
        fs::write(root.join("app/b.py"), "bad\n").unwrap();
        (doc, calls() - before)
    };
    let (doc, alone) = lint("", 0);
    assert!(alone > 0, "{doc}");

    let again = "lint: { also: { again: {} } }\n";
    let other = "lint: { also: { again: { flags: [--line-length, '90'] } } }\n";
    let (doc, both) = lint(other, 0);
    assert!(both > alone, "{doc}");
    assert_eq!(names(&doc), ["python.lint", "python.lint-again"], "{doc}");

    // The red one comes last, because a later run looks at its file again.
    for exit in [0, 1] {
        let (doc, both) = lint(again, exit);
        assert_eq!(both, alone, "{doc}");
        assert_eq!(names(&doc), ["python.lint"], "{doc}");
    }
}

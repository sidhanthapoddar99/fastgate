//! Two runs of one tool that ask the same.

use super::{LINTED, PYTHON, RUFF, fixture};
use crate::common::{code, conforms, git};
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

#[test]
fn two_units_that_ask_for_the_same_check_run_it_once_and_both_report_it() {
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
        let (doc, out) = sample.json(&["lint"]);
        assert_eq!(code(&out), exit, "{doc}");
        conforms(&sample, &["lint"], &doc);
        fs::write(root.join("app/a.py"), "original\n").unwrap();
        fs::write(root.join("app/b.py"), "bad\n").unwrap();
        (doc, calls() - before)
    };
    let (doc, alone) = lint("", 0);
    assert!(doc.get("shared_units").is_none() && alone > 0, "{doc}");

    let again = "lint: { also: { again: {} } }\n";
    for exit in [0, 1] {
        let (doc, both) = lint(again, exit);
        assert_eq!(both, alone, "{doc}");
        assert_eq!(
            doc["shared_units"]["python.lint-again"], "python.lint",
            "{doc}"
        );
        let units = doc["units"].as_array().unwrap();
        let names: Vec<_> = units.iter().map(|unit| &unit["name"]).collect();
        assert_eq!(names, ["python.lint", "python.lint-again"], "{doc}");
        assert_eq!(units[0]["status"], units[1]["status"], "{doc}");
        assert_eq!(units[0]["findings"], units[1]["findings"], "{doc}");
    }

    let other = "lint: { also: { again: { flags: [--line-length, '90'] } } }\n";
    let (doc, both) = lint(other, 0);
    assert!(doc.get("shared_units").is_none() && both > alone, "{doc}");
}

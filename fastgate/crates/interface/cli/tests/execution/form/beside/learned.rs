//! A learned file after a recipe dependency is removed.

use super::{Project, check, project, states};
use crate::common::target;

/// A recipe makes two files. Only one is named in reads, so the watch learns
/// the second when the test opens it. Dropping the dependency cannot prove
/// the test stopped reading that file.
fn before_split() -> Project {
    let p = project(
        &[
            ("early", ", gen/named], recipes: [late]"),
            ("wants", "], recipes: [late]"),
        ],
        &[],
    );
    p.write(
        ".fastgate/recipes/late.yaml",
        "run: [sh, tools/late]\nreads: [tools/seed]\nwrites: [gen/named, gen/late]\n",
    );
    p.write(
        "tools/late",
        r#"set -e
mkdir -p gen
if [ -e NOTES/beside ]; then
    timeout 15 sh -c 'until [ -e NOTES/read ]; do sleep 0.05; done'
fi
cp tools/seed gen/named
cp tools/seed gen/late
touch NOTES/done
"#,
    );
    p.write(
        "tools/note",
        r#"set -e
[ "$1" = early ] || exit 0
[ -e NOTES/skip ] || cat "$(echo zen/late | tr z g)" > NOTES/saw
touch NOTES/read
timeout 15 sh -c 'until [ -e NOTES/done ]; do sleep 0.05; done'
"#,
    );
    p.commit("wait for the recipe");
    p
}

#[test]
fn a_learned_output_of_a_former_recipe_is_not_the_checks_own_write() {
    after_split(true);
    after_split(false);
}

fn after_split(still_reads: bool) {
    let p = before_split();
    let ask = |args: &[&str]| {
        let (doc, exit) = p.ask(args);
        assert_eq!(exit, 0, "{doc}");
        doc
    };
    ask(&["run", "early.run"]);
    assert_eq!(
        states(&ask(&["run", "early.run"])),
        ["early.run passed reused"]
    );
    for mark in ["read", "done", "saw"] {
        std::fs::remove_file(p.notes.join(mark)).unwrap();
    }
    p.write(".fastgate/boundaries/early.yaml", &check("early", "]"));
    p.write("tools/seed", "two\n");
    p.commit("only wants still waits for late");
    p.write(".git/notes/beside", "");
    if !still_reads {
        p.write(".git/notes/skip", "");
    }
    let report = ask(&["run"]);
    let saw = std::fs::read_to_string(p.notes.join("saw")).ok();
    assert_eq!(saw.as_deref(), still_reads.then_some("one\n"));
    let why = &target(&report, "early.run")["cache"]["why"];
    assert!(
        why.as_str()
            .unwrap_or_default()
            .contains("earlier pass read"),
        "{why}"
    );
    check_warning(&report);
    assert_eq!(
        states(&ask(&["run", "early.run"])),
        ["early.run passed fresh"]
    );
}

fn check_warning(report: &serde_json::Value) {
    let warning = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "FG6038")
        .unwrap_or_else(|| panic!("{report}"));
    let cause = warning["cause"].as_str().unwrap();
    assert!(
        cause.contains("gen/late") && cause.contains("recipes: [late]"),
        "{cause}"
    );
    assert!(
        !cause.contains("writes:") && !cause.contains(".fastignore"),
        "{cause}"
    );
}
